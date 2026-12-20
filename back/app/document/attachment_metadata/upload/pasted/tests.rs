use super::*;
use crate::app::document::agent_library::tests::{document, user};
use crate::core::storage::file_key;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    sync::Notify,
    time::{Duration, timeout},
};

#[derive(Default, Clone)]
pub(super) struct Images {
    calls: Arc<AtomicUsize>,
    png: Arc<Vec<u8>>,
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl Images {
    pub(super) async fn get(&self, url: &url::Url) -> Vec<u8> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match url.path() {
            "/hold" => {
                self.started.notify_one();
                self.release.notified().await;
            }
            "/invalid" => return b"<svg/>".to_vec(),
            "/broken" => return b"\x89PNG\r\n\x1a\n".to_vec(),
            _ => {}
        }
        self.png.as_ref().clone()
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a bound synthetic file store"]
async fn postgres_document_import_image_reauthorizes_before_publishing_original_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (owner, token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (editor, collab) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (_, reader) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (id, share) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let (managed, _) = document(&mut tx, Some(owner), None, "text", &[]).await;
    sqlx::query("UPDATE documents SET deletion_protected=true WHERE id=$1")
        .bind(managed)
        .execute(&mut *tx)
        .await?;
    let root = configured_file_root().expect("Synthetic file store");
    std::fs::create_dir_all(&root)?;
    sqlx::query("INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let store: Uuid = sqlx::query_scalar("SELECT id FROM file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await?;
    let marker = root.join(".store-uuid");
    if !marker.exists() {
        std::fs::write(&marker, store.to_string())?;
    }
    assert_eq!(std::fs::read_to_string(marker)?.trim(), store.to_string());
    tx.commit().await?;
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 1).write_to(&mut png, image::ImageFormat::Png)?;
    let images = Images {
        png: Arc::new(png.into_inner()),
        ..Default::default()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/documents", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let app: Router = crate::app::document::routes()
        .layer(axum::Extension(images.clone()))
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let request = |document: Uuid, jwt: &str, url: &str| {
        client
            .post(format!("{base}/{document}/import-image"))
            .bearer_auth(jwt)
            .json(&json!({"url":url}))
            .send()
    };
    let url = "https://images.example.invalid/photo";
    for denied in [
        "http://images.example.invalid/photo",
        "https://user@example.invalid/image",
        "https://127.0.0.1/image",
    ] {
        assert_eq!(
            request(id, &token, denied).await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        request(id, &reader, url).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(managed, &token, url).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(images.calls.load(Ordering::SeqCst), 0);
    for invalid in [
        "https://images.example.invalid/invalid",
        "https://images.example.invalid/broken",
    ] {
        assert_eq!(
            request(id, &token, invalid).await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write) VALUES(gen_random_uuid(),$1,$2,true)").bind(share).bind(editor).execute(&pool).await?;
    let pending = tokio::spawn(request(id, &collab, "https://images.example.invalid/hold"));
    timeout(Duration::from_secs(3), images.started.notified()).await?;
    let mut tx = pool.begin().await?;
    crate::core::user::lock_account_sharing(&mut tx).await?;
    sqlx::query("UPDATE share_grants SET can_write=false WHERE share_id=$1 AND user_id=$2")
        .bind(share)
        .bind(editor)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE documents SET metadata=$2,lock_version=lock_version+1 WHERE id=$1")
        .bind(id)
        .bind(json!({"other":true}))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    images.release.notify_one();
    assert_eq!(pending.await??.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM document_attachments WHERE document_id=$1"
        )
        .bind(id)
        .fetch_one(&pool)
        .await?,
        0
    );
    let response = request(id, &token, url).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let entry: Entry = response.json().await?;
    assert_eq!(entry.name, "pasted-image.png");
    assert_eq!(entry.media_type, "image/png");
    assert_eq!(entry.size_bytes, images.png.len() as u64);
    let attachment = entry.id;
    let bytes = client
        .get(format!("{base}/{id}/attachments/{attachment}"))
        .bearer_auth(&token)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    assert_eq!(bytes.as_ref(), images.png.as_slice());
    let (revision,version,metadata):(i32,i32,Value)=sqlx::query_as("SELECT d.revision,d.lock_version,d.metadata FROM documents d JOIN document_attachments a ON a.document_id=d.id AND a.active JOIN files f ON f.id=a.id JOIN file_aliases u ON u.file_id=f.id WHERE d.id=$1 AND f.id=$2 AND u.uri=$3").bind(id).bind(attachment).bind(format!("document://{id}/attachments/{attachment}")).fetch_one(&pool).await?;
    assert_eq!((revision, version), (1, 3));
    assert_eq!(metadata["other"], true);
    assert_eq!(metadata["document_attachments"], json!([entry]));
    server.abort();
    std::fs::remove_file(root.join(file_key(attachment)))?;
    Ok(())
}
