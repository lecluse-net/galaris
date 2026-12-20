//! Rebuild native Document search companions from the current source, never
//! from an event payload. Startup and periodic repair cover missed events.
use super::*;
use crate::core::websocket::Wakeup;
use sqlx::postgres::PgConnectOptions;
use std::{
    collections::VecDeque,
    sync::{Mutex, Weak},
};
use tokio::sync::Notify;

#[derive(sqlx::FromRow)]
struct Source {
    id: Uuid,
    title: String,
    #[sqlx(json)]
    keywords: Vec<String>,
    content_hash: String,
    summary_content_hash: String,
}

/// A pre-existing projection can outlive a change of storage or source
/// evidence. It is not sufficient proof that a document may be linked.
pub(in crate::app::memory) async fn fact_target(
    db: &mut PgConnection,
    document: Uuid,
    update: bool,
) -> Result<bool, sqlx::Error> {
    if update {
        refresh(db, Scope::Targets(&[document])).await?;
    }
    static TARGET: LazyLock<String> = LazyLock::new(|| statement(
        "SELECT EXISTS(SELECT FROM (/* document sources */) d
            JOIN public.memory_items m ON m.id=d.id
            WHERE d.id=$1 AND m.node_kind='document' AND m.deleted_at IS NULL AND m.read_only
              AND m.metadata->'document_source_revision'=to_jsonb(d.revision)
              AND m.metadata->>'document_content_hash'=d.content_hash FOR SHARE OF m)",
    ));
    sqlx::query_scalar(&TARGET)
        .bind(document)
        .fetch_one(db)
        .await
}

pub(in crate::app::memory) enum Scope<'a> {
    Targets(&'a [Uuid]),
    Page(Option<Uuid>),
}

pub(in crate::app::memory) async fn refresh(
    db: &mut PgConnection,
    scope: Scope<'_>,
) -> Result<Option<Uuid>, sqlx::Error> {
    // Separate prepared plans keep a notification targeted even when the
    // periodic scan is large enough to favor a sequential scan.
    const SOURCES: &str =
        "SELECT id,title,keywords,content_hash,summary_content_hash FROM (/* document sources */) live";
    static TARGETS: LazyLock<String> = LazyLock::new(|| {
        statement(&format!("{SOURCES} WHERE id=ANY($1::uuid[]) ORDER BY id FOR SHARE"))
    });
    static PAGE: LazyLock<String> = LazyLock::new(|| {
        statement(&format!(
            "{SOURCES} WHERE ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 250 FOR SHARE"
        ))
    });
    static CHANGED: LazyLock<String> = LazyLock::new(|| statement(include_str!("documents.sql")));
    let sources = match scope {
        Scope::Targets(ids) => sqlx::query_as::<_, Source>(&TARGETS).bind(ids),
        Scope::Page(cursor) => sqlx::query_as::<_, Source>(&PAGE).bind(cursor),
    }
    .fetch_all(&mut *db)
    .await?;
    if sources.is_empty() {
        return Ok(None);
    }
    let records = sources
        .iter()
        .map(|source| {
            let hash = fingerprint(
                &source.content_hash,
                &source.title,
                &source.keywords,
                "text",
                "text/html",
                &source.summary_content_hash,
            );
            json!({"id":source.id,"fingerprint":hash})
        })
        .collect::<Vec<_>>();
    let changed = sqlx::query_as::<_, (Uuid, String)>(&CHANGED)
        .bind(sqlx::types::Json(records))
        .bind(digest(""))
        .fetch_all(&mut *db)
        .await?;
    // The full scan already schedules incomplete indexes in bulk. A targeted
    // notification must also survive a temporarily unconfigured provider.
    if matches!(scope, Scope::Targets(_)) {
        crate::app::memory::projection::stage_indexes(db, &changed).await?;
    }
    Ok(sources.get(249).map(|d| d.id))
}

pub(super) async fn current(job: &Job, db: &mut PgConnection) -> Result<Option<bool>, sqlx::Error> {
    static CURRENT: LazyLock<String> = LazyLock::new(|| statement(
        "SELECT (m.semantic_fingerprint=$2 AND d.revision=$3
          AND d.owner_agent_id IS NOT DISTINCT FROM $4 AND d.owner_user_id IS NOT DISTINCT FROM $5
          AND d.content_hash=$6 AND d.summary_content_hash=$7 AND d.content=$8 AND d.summary_content=$9
          AND d.title=$10 AND d.keywords=$11 AND d.search_text=$12) IS TRUE
         FROM (/* document sources */) d JOIN public.memory_items m ON m.id=d.id
         WHERE d.id=$1 AND (/* eligible document */)
         FOR SHARE OF d FOR UPDATE OF m",
    ));
    sqlx::query_scalar(&CURRENT)
        .bind(job.item_id)
        .bind(&job.semantic_fingerprint)
        .bind(job.document_revision)
        .bind(job.owner_agent_id)
        .bind(job.owner_user_id)
        .bind(&job.content_hash)
        .bind(&job.summary_hash)
        .bind(&job.content)
        .bind(&job.summary_content)
        .bind(&job.title)
        .bind(json!(job.keywords))
        .bind(&job.search_text)
        .fetch_optional(db)
        .await
}

const PENDING: usize = 256;
const BATCH: usize = 32;

struct Inbox {
    pool: Weak<PgConnectOptions>,
    ids: VecDeque<Uuid>,
}

impl Inbox {
    fn owns(&self, pool: &PgPool) -> bool {
        self.pool.ptr_eq(&Arc::downgrade(&pool.connect_options()))
    }
}

static INBOX: Mutex<Option<Inbox>> = Mutex::new(None);
static READY: Notify = Notify::const_new();

pub(crate) fn document_wakeup() -> Wakeup {
    Wakeup::Observer(
        |pool, event| {
            let Some(("document.create" | "document.update", data)) = event else {
                return;
            };
            let Some(id) = data["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
                return;
            };
            let mut slot = INBOX.lock().unwrap();
            let Some(inbox) = slot.as_mut().filter(|inbox| inbox.owns(pool)) else {
                return;
            };
            // Only hints are buffered. Periodic repair reads canonical Documents
            // after overflow, connection gaps or a failed batch.
            if inbox.ids.len() < PENDING && !inbox.ids.contains(&id) {
                inbox.ids.push_back(id);
                if inbox.ids.len() == 1 {
                    READY.notify_one();
                }
            }
        },
        |pool, online| {
            // Keep pending hints on reconnect. Repair has its own schedule.
            if online {
                let mut slot = INBOX.lock().unwrap();
                if slot.as_ref().is_none_or(|inbox| !inbox.owns(pool)) {
                    *slot = Some(Inbox {
                        pool: Arc::downgrade(&pool.connect_options()),
                        ids: VecDeque::with_capacity(PENDING),
                    });
                }
            }
        },
    )
}

fn take_batch(pool: &PgPool) -> Vec<Uuid> {
    let mut slot = INBOX.lock().unwrap();
    let Some(inbox) = slot.as_mut().filter(|inbox| inbox.owns(pool)) else {
        return Vec::new();
    };
    // Detach before the SQL read so a newer commit for the same ID can wake us.
    let count = inbox.ids.len().min(BATCH);
    inbox.ids.drain(..count).collect()
}

pub(super) async fn serve(pool: &PgPool, shutdown: &CancellationToken) {
    loop {
        let ids = take_batch(pool);
        if ids.is_empty() {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = READY.notified() => continue,
            }
        }
        let apply = async {
            let mut tx = pool.begin().await?;
            refresh(&mut tx, Scope::Targets(&ids)).await?;
            tx.commit().await
        };
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = apply => if result.is_err() {
                tracing::warn!("Memory Document notification batch failed");
                tokio::select! {
                    _ = shutdown.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
            }
        }
    }
}

#[tokio::test]
async fn document_notices_coalesce_bursts_without_cross_pool_or_reconnect_scans() {
    use futures_util::FutureExt;

    let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let other = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let Wakeup::Observer(observe, connected) = document_wakeup() else {
        unreachable!()
    };
    let id = Uuid::new_v4();
    let notice = json!({"id":id});
    connected(&pool, true);
    observe(&pool, None);
    observe(&pool, Some(("memory.update", &notice)));
    observe(&pool, Some(("document.update", &json!({"id":"invalid"}))));
    observe(&other, Some(("document.create", &notice)));
    assert!(READY.notified().now_or_never().is_none());
    assert!(take_batch(&pool).is_empty());

    observe(&pool, Some(("document.create", &notice)));
    observe(&pool, Some(("document.update", &notice)));
    assert!(READY.notified().now_or_never().is_some());
    connected(&pool, false);
    connected(&pool, true);
    observe(&pool, None);
    assert!(READY.notified().now_or_never().is_none());
    assert!(take_batch(&other).is_empty());
    assert_eq!(take_batch(&pool), [id]);

    // A second commit during the first read requires another current-source read.
    observe(&pool, Some(("document.update", &notice)));
    assert!(READY.notified().now_or_never().is_some());
    assert_eq!(take_batch(&pool), [id]);
    let burst: Vec<_> = (0..=PENDING).map(|i| Uuid::from_u128(i as u128)).collect();
    for id in &burst {
        observe(&pool, Some(("document.update", &json!({"id":id}))));
    }
    assert!(READY.notified().now_or_never().is_some());
    for expected in burst[..PENDING].chunks(BATCH) {
        assert_eq!(take_batch(&pool), expected);
    }
    assert!(take_batch(&pool).is_empty());
}
