use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

use image::GenericImageView;
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};

use super::*;
use crate::app::file_share::managed::open_owned as open_owned_managed_file;

/// A checked-in fixture is unnecessary: two solid-color synthetic pages,
/// with normal PDF objects, content streams and an exact cross-reference table.
fn pdf(width: u32, height: u32) -> Vec<u8> {
    let stream = |color: &str| {
        let body = format!("{color} rg 0 0 {width} {height} re f\n");
        format!("<< /Length {} >>\nstream\n{body}endstream", body.len())
    };
    let object = |contents: u32| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << >> /Contents {contents} 0 R >>"
        )
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_owned(),
        object(4),
        stream("1 0 0"),
        object(6),
        stream("0 0 1"),
    ];
    assemble(&objects)
}

fn assemble(objects: &[String]) -> Vec<u8> {
    let size = objects.len() + 1;
    let mut output = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(output.len());
        output.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
    }
    let xref = output.len();
    output.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").bytes());
    for offset in offsets {
        output.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    output.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes(),
    );
    output
}

pub(crate) fn physical_pages() -> Vec<u8> {
    let kids = (0..500)
        .map(|i| format!("{} 0 R ", 4 + 2 * i))
        .collect::<String>();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count 500 >>"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for i in 0..500 {
        let body = if i == 123 {
            String::new()
        } else {
            format!(
                "BT /F1 12 Tf 12 50 Td (Synthetic page {}) Tj ET\nBT /F1 1 Tf 2 10 Td ({}) Tj ET\n",
                i + 1,
                "typed evidence ".repeat(12)
            )
        };
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 100] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",5+2*i));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{body}endstream",
            body.len()
        ));
    }
    assemble(&objects)
}

#[tokio::test]
async fn pdf_page_text_keeps_500_physical_ordinals_and_the_last_sentinel() {
    let cancel = CancellationToken::new();
    let pages = extract_text(physical_pages(), &cancel).await.unwrap();
    assert_eq!(pages.len(), 500);
    assert!(pages[0].contains("Synthetic page 1"));
    assert_eq!(pages[123], "");
    assert!(pages[499].contains("Synthetic page 500"));
    cancel.cancel();
    assert_eq!(
        extract_text(physical_pages(), &cancel).await,
        Err(Error::Cancelled)
    );
}

fn assert_blue(bytes: &[u8], width: u32, height: u32) {
    let png = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).unwrap();
    assert_eq!(png.dimensions(), (width, height));
    let pixel = png.get_pixel(width / 2, height / 2);
    assert!(pixel[2] > 200 && pixel[0] < 30, "{pixel:?}");
}

#[test]
fn pdf_conversion_key_matches_the_legacy_unicode_json_encoding() {
    let context = Context {
        agent_id: 1,
        work_id: None,
        runtime: "internal",
    };
    let request = Request {
        source: "file://00000000-0000-4000-8000-000000000001",
        destination: "file://",
        page: 2,
    };
    let source = Source {
        name: "Été.pdf".into(),
        media_type: "application/pdf".into(),
        size: 700,
        digest: "manual-hash".into(),
    };
    assert_eq!(
        operation_key(context, request, &source),
        "2b0c745d1a099a7161ffcd1f7e29ce320383bc4edb1e3dbc86e0e4ba38a9476e"
    );
    assert_ne!(
        operation_key(context, request, &source),
        operation_key(context, Request { page: 1, ..request }, &source)
    );
}

#[tokio::test]
async fn pdf_page_renders_only_the_requested_page_and_bounds_resolution() {
    let cancel = CancellationToken::new();
    let small = render::page(pdf(80, 40), 2, &cancel).await.unwrap();
    assert_eq!((small.pages, small.width, small.height), (2, 160, 80));
    assert_blue(&small.png, 160, 80);

    let large = render::page(pdf(2000, 1000), 2, &cancel).await.unwrap();
    assert_eq!((large.pages, large.width, large.height), (2, 3000, 1500));
    assert_blue(&large.png, 3000, 1500);
    assert!(large.png.len() <= MAX_PNG);
}

#[tokio::test]
async fn pdf_page_rejects_bad_inputs_and_cancelled_work_without_output() {
    let cancel = CancellationToken::new();
    assert!(matches!(
        render::page(pdf(80, 40), 0, &cancel).await,
        Err(Error::InvalidPage)
    ));
    assert!(matches!(
        render::page(pdf(80, 40), 3, &cancel).await,
        Err(Error::PageOutsideDocument(2))
    ));
    for invalid in [
        b"arbitrary input".to_vec(),
        b"%PDF-1.4\ninvalid structure".to_vec(),
    ] {
        assert!(matches!(
            render::page(invalid, 1, &cancel).await,
            Err(Error::InvalidPdf)
        ));
    }
    cancel.cancel();
    assert!(matches!(
        render::page(pdf(80, 40), 1, &cancel).await,
        Err(Error::Cancelled)
    ));
}

struct TestPermit {
    allowed: AtomicBool,
    checks: AtomicUsize,
    pause: Option<usize>,
    reached: Notify,
    resume: Notify,
}

impl TestPermit {
    fn new(pause: Option<usize>) -> Self {
        Self {
            allowed: AtomicBool::new(true),
            checks: AtomicUsize::new(0),
            pause,
            reached: Notify::new(),
            resume: Notify::new(),
        }
    }
}

impl Authority for TestPermit {
    async fn revalidate(
        &self,
        _: &mut Transaction<'_, Postgres>,
        _: Context<'_>,
        _: Request<'_>,
    ) -> Result<bool, sqlx::Error> {
        if self.pause == Some(self.checks.fetch_add(1, Ordering::SeqCst) + 1) {
            self.reached.notify_one();
            self.resume.notified().await;
        }
        Ok(self.allowed.load(Ordering::SeqCst))
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn new_agent(pool: &PgPool) -> i32 {
    let uid: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("pdf-{}@example.invalid", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES('Synthetic PDF','X') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         VALUES($1,$2,'Synthetic','PDF',$3) RETURNING id",
    )
    .bind(uid)
    .bind(title)
    .bind(format!("pdf-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn persist_source(pool: &PgPool, root: &Path, agent: i32, content: Vec<u8>) -> String {
    let mut tx = pool.begin().await.unwrap();
    let uri = managed::create(
        &mut tx,
        root,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id: agent,
            name: "Synthetic été.pdf",
            media_type: "application/pdf",
            content,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    uri
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_pdf_page_publishes_one_owned_png_and_rechecks_live_authority() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let fixture = Scratch(
        crate::core::storage::configured_file_root()
            .expect("disposable file store")
            .join(format!("pdf-page-{}", Uuid::new_v4())),
    );
    fs::create_dir(&fixture.0).unwrap();
    sqlx::query(
        "INSERT INTO public.file_stores (id,code) VALUES(gen_random_uuid(),'disk')
         ON CONFLICT(code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&pool)
        .await
        .unwrap();
    fs::write(fixture.0.join(".store-uuid"), store.to_string()).unwrap();

    let agent_id = new_agent(&pool).await;
    let outsider = new_agent(&pool).await;
    let context = Context {
        agent_id,
        work_id: None,
        runtime: "internal",
    };
    let root = &fixture.0;
    let original = pdf(80, 40);
    let source = persist_source(&pool, root, agent_id, original.clone()).await;
    let request = Request {
        source: &source,
        destination: "file://",
        page: 2,
    };
    let allowed = TestPermit::new(None);
    let cancel = CancellationToken::new();

    assert_eq!(
        convert_owned_pdf(
            &pool,
            root,
            &allowed,
            Context {
                agent_id: outsider,
                ..context
            },
            request,
            &cancel
        )
        .await,
        Err(Error::Unavailable),
    );
    // Both calls race through snapshot/render. Only one managed row may be
    // published; the second must reuse a verified receipt.
    let (a, b) = tokio::join!(
        convert_owned_pdf(&pool, root, &allowed, context, request, &cancel),
        convert_owned_pdf(&pool, root, &allowed, context, request, &cancel),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.uri, b.uri);
    assert_ne!(a.reused, b.reused);
    assert_eq!(a.source_uri, source);
    assert_eq!((a.page, a.page_count, a.width, a.height), (2, 2, 160, 80));
    assert_eq!(a.media_type, "image/png");

    let id = managed::file_id(&a.uri).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let result = open_owned_managed_file(&mut tx, root, agent_id, id)
        .await
        .unwrap();
    let from = open_owned_managed_file(&mut tx, root, agent_id, managed::file_id(&source).unwrap())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(from.size as usize, original.len());
    assert_eq!(from.sha256, hex::encode(Sha256::digest(&original)));
    let mut content = Vec::new();
    result
        .file
        .take(a.size as u64 + 1)
        .read_to_end(&mut content)
        .await
        .unwrap();
    assert_eq!(content.len(), a.size);
    assert_blue(&content, a.width, a.height);

    // Lost result can be replayed, but not once the starting authority or
    // source ownership is withdrawn.
    let replayed = convert_owned_pdf(&pool, root, &allowed, context, request, &cancel)
        .await
        .unwrap();
    assert!(replayed.reused && replayed.uri == a.uri);
    allowed.allowed.store(false, Ordering::SeqCst);
    assert_eq!(
        convert_owned_pdf(&pool, root, &allowed, context, request, &cancel).await,
        Err(Error::Denied),
    );
    allowed.allowed.store(true, Ordering::SeqCst);
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(managed::file_id(&source).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        convert_owned_pdf(&pool, root, &allowed, context, request, &cancel).await,
        Err(Error::Unavailable),
    );

    let another = persist_source(&pool, root, agent_id, original.clone()).await;
    let late = TestPermit::new(Some(3));
    let denied = async {
        timeout(Duration::from_secs(8), late.reached.notified())
            .await
            .unwrap();
        late.allowed.store(false, Ordering::SeqCst);
        late.resume.notify_one();
    };
    let (result, ()) = tokio::join!(
        convert_owned_pdf(
            &pool,
            root,
            &late,
            context,
            Request {
                source: &another,
                ..request
            },
            &cancel
        ),
        denied,
    );
    assert_eq!(result, Err(Error::Denied));

    // Let the conversion reach the actual database publication wait, then
    // revoke the permit before that wait releases. A check placed before the
    // lock would incorrectly commit a new image after the revocation.
    let stalled = TestPermit::new(None);
    let mut blocker = pool.begin().await.unwrap();
    let blocking_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    lock_operation_memos(&mut blocker, agent_id).await.unwrap();
    let revoked = async {
        timeout(Duration::from_secs(8), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                     WHERE state='active' AND $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(blocking_pid)
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        stalled.allowed.store(false, Ordering::SeqCst);
        blocker.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(
        convert_owned_pdf(
            &pool,
            root,
            &stalled,
            context,
            Request {
                source: &another,
                ..request
            },
            &cancel
        ),
        revoked,
    );
    assert_eq!(result, Err(Error::Denied));

    let images: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.files JOIN public.file_owners o ON o.file_id=files.id
         WHERE o.agent_id=$1 AND files.media_type='image/png'",
    )
    .bind(agent_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(images, 1);
    // A cached derivative also needs its own live ownership. A receipt is
    // not a grant and may not turn a revoked output into a readable one.
    let request = Request {
        source: &another,
        ..request
    };
    let old = convert_owned_pdf(&pool, root, &allowed, context, request, &cancel)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(managed::file_id(&old.uri).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let new = convert_owned_pdf(&pool, root, &allowed, context, request, &cancel)
        .await
        .unwrap();
    assert!(!new.reused && old.uri != new.uri);
}
