//! Repair just the native projections this worker can rebuild. The global
//! semantic_reconcile queue also covers Documents and other provider-owned data.
use super::*;

#[derive(sqlx::FromRow)]
struct Projection {
    item_id: Uuid,
    title: String,
    #[sqlx(json)]
    keywords: Vec<String>,
    media_type: String,
    content_hash: String,
    summary_hash: String,
    semantic_fingerprint: String,
    complete: bool,
}

pub(in crate::app::memory) async fn page(
    db: &mut PgConnection,
    after: Option<Uuid>,
    key: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    repair_page(db, after, key, false, true, &mut Counts::default()).await
}

#[derive(Default)]
pub(in crate::app::memory) struct Counts {
    scanned: u64,
    current: u64,
    queued: u64,
}

pub(in crate::app::memory) async fn repair_page(
    db: &mut PgConnection,
    after: Option<Uuid>,
    key: &str,
    force: bool,
    background: bool,
    counts: &mut Counts,
) -> Result<Option<Uuid>, sqlx::Error> {
    static REPAIR: LazyLock<String> = LazyLock::new(|| statement(include_str!("repair.sql")));
    static BACKGROUND: LazyLock<String> = LazyLock::new(|| REPAIR.replace("/* skip busy */", "SKIP LOCKED"));
    let sql = if background { &BACKGROUND } else { &REPAIR };
    let items = sqlx::query_as::<_, Projection>(sql.as_str())
        .bind(after)
        .bind(i32::from(INDEX_VERSION))
        .bind(key)
        .fetch_all(&mut *db)
        .await?;
    let next = items.get(249).map(|p| p.item_id);
    counts.scanned += items.len() as u64;
    let mut repairs = Vec::new();
    for item in items {
        let fresh = fingerprint(
            &item.content_hash,
            &item.title,
            &item.keywords,
            "text",
            &item.media_type,
            &item.summary_hash,
        );
        let current = item.complete && fresh == item.semantic_fingerprint;
        counts.current += u64::from(current);
        if force || !current {
            let item_id = item.item_id;
            let job_key = digest(&format!("semantic_index:{item_id}:{fresh}:{key}"));
            repairs.push(
                json!({"item_id":item_id,"fingerprint":fresh,"job_id":Uuid::new_v4(),"job_key":job_key}),
            );
        }
    }
    if !repairs.is_empty() {
        let queued = sqlx::query(include_str!("stage.sql"))
            .bind(sqlx::types::Json(repairs))
            .bind(key)
            .bind(force)
            .execute(&mut *db)
            .await?
            .rows_affected();
        if queued > 0 {
            counts.queued += queued;
            crate::core::websocket::notify(db, "memory.index", None, Value::Null).await?;
        }
    }
    Ok(next)
}

// PostgreSQL estimates the full eligibility scan even though each transaction
// stops at 250 items. Compiling that plan again for every page dominates the scan.
async fn page_transaction(pool: &PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
    Ok(tx)
}

/// Queue only projections that the native consumer can claim. A model change
/// during the scan interrupts the command so its result never mixes keys.
pub(in crate::app::memory) async fn rebuild(
    pool: &PgPool,
    force: bool,
) -> Result<Value, sqlx::Error> {
    let mut db = pool.acquire().await?;
    let Some(model) = configured_embeddings::current(&mut db).await? else {
        return Ok(json!({"model_configured":false,"scanned":0,"current":0,"queued":0}));
    };
    drop(db);
    let key = model.key();
    let mut counts = Counts::default();
    let mut after = None;
    loop {
        let mut tx = page_transaction(pool).await?;
        if configured_embeddings::current_key(&mut tx)
            .await?
            .is_none_or(|current| current != key)
        {
            return Err(sqlx::Error::Protocol(
                "Vector model changed during memory rebuild".into(),
            ));
        }
        after = repair_page(&mut tx, after, &key, force, false, &mut counts).await?;
        tx.commit().await?;
        if after.is_none() {
            break;
        }
    }
    Ok(
        json!({"model_configured":true,"model_code":model.code(),"scanned":counts.scanned,
        "current":counts.current,"queued":counts.queued}),
    )
}

async fn scan(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut cursor = None;
    loop {
        let mut tx = page_transaction(pool).await?;
        cursor = documents::refresh(&mut tx, documents::Scope::Page(cursor)).await?;
        tx.commit().await?;
        if cursor.is_none() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let mut after = None;
    loop {
        let mut tx = page_transaction(pool).await?;
        let Some(key) = configured_embeddings::current_key(&mut tx).await? else {
            return tx.rollback().await;
        };
        after = page(&mut tx, after, &key).await?;
        tx.commit().await?;
        if after.is_none() {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}

pub(super) async fn serve(pool: &PgPool, shutdown: &CancellationToken) {
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled()=>return,
            result=scan(pool)=>{
                if let Err(error)=result {
                    if error.as_database_error().and_then(|e|e.code()).as_deref()!=Some("42P01"){
                        tracing::warn!("Memory projection repair database operation failed");
                    }
                }
            }
        }
        tokio::select! {
            _ =shutdown.cancelled()=>return,
            _ =tokio::time::sleep(Duration::from_secs(300))=>{}
        }
    }
}
