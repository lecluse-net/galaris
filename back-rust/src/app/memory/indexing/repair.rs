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
    let sql = statement(include_str!("repair.sql"));
    let items = sqlx::query_as::<_, Projection>(&sql)
        .bind(after)
        .bind(i32::from(INDEX_VERSION))
        .bind(key)
        .fetch_all(&mut *db)
        .await?;
    let next = items.get(249).map(|p| p.item_id);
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
        if !item.complete || fresh != item.semantic_fingerprint {
            let item_id = item.item_id;
            let job_key = digest(&format!("semantic_index:{item_id}:{fresh}:{key}"));
            repairs.push(
                json!({"item_id":item_id,"fingerprint":fresh,"job_id":Uuid::new_v4(),"job_key":job_key}),
            );
        }
    }
    if !repairs.is_empty() {
        sqlx::query(include_str!("stage.sql"))
            .bind(sqlx::types::Json(repairs))
            .bind(key)
            .execute(db)
            .await?;
    }
    Ok(next)
}

async fn scan(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut cursor = None;
    loop {
        let mut tx = pool.begin().await?;
        cursor = documents::refresh(&mut tx, None, cursor).await?;
        tx.commit().await?;
        if cursor.is_none() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let mut after = None;
    loop {
        let mut tx = pool.begin().await?;
        let Some(model) = configured_embeddings::current(&mut tx).await? else {
            return tx.rollback().await;
        };
        after = page(&mut tx, after, &model.key()).await?;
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
