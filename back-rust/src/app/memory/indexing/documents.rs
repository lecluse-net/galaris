//! Rebuild native Document search companions from the current source, never
//! from an event payload. Startup and periodic repair cover missed events.
use super::*;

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
        refresh(db, Some(document), None).await?;
    }
    sqlx::query_scalar(&statement(
        "SELECT EXISTS(SELECT FROM (/* document sources */) d
            JOIN public.memory_items m ON m.id=d.id
            WHERE d.id=$1 AND m.node_kind='document' AND m.deleted_at IS NULL AND m.read_only
              AND m.metadata->'document_source_revision'=to_jsonb(d.revision)
              AND m.metadata->>'document_content_hash'=d.content_hash FOR SHARE OF m)",
    ))
    .bind(document)
    .fetch_one(db)
    .await
}

pub(in crate::app::memory) async fn refresh(
    db: &mut PgConnection,
    target: Option<Uuid>,
    after: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let sources = sqlx::query_as::<_, Source>(&statement(
        "SELECT id,title,keywords,content_hash,summary_content_hash FROM (/* document sources */) live
         WHERE ($1::uuid IS NULL OR id=$1) AND ($2::uuid IS NULL OR id>$2)
         ORDER BY id LIMIT 250 FOR SHARE",
    ))
    .bind(target)
    .bind(after)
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
    let changed = sqlx::query_as::<_, (Uuid, String)>(&statement(include_str!("documents.sql")))
        .bind(sqlx::types::Json(records))
        .bind(digest(""))
        .fetch_all(&mut *db)
        .await?;
    // The full scan already schedules incomplete indexes in bulk. A targeted
    // notification must also survive a temporarily unconfigured provider.
    if target.is_some() {
        for (item, hash) in changed {
            crate::app::memory::projection::stage_index(db, item, &hash).await?;
        }
    }
    Ok(sources.get(249).map(|d| d.id))
}

pub(super) async fn current(job: &Job, db: &mut PgConnection) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(&statement(
        "SELECT (m.semantic_fingerprint=$2 AND d.revision=$3
          AND d.owner_agent_id IS NOT DISTINCT FROM $4 AND d.owner_user_id IS NOT DISTINCT FROM $5
          AND d.content_hash=$6 AND d.summary_content_hash=$7 AND d.content=$8 AND d.summary_content=$9
          AND d.title=$10 AND d.keywords=$11 AND d.search_text=$12) IS TRUE
         FROM (/* document sources */) d JOIN public.memory_items m ON m.id=d.id
         WHERE d.id=$1 AND (/* eligible document */)
         FOR SHARE OF d FOR UPDATE OF m",
    ))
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

async fn listen(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut listener = sqlx::postgres::PgListener::connect_with(pool).await?;
    listener.listen(crate::core::websocket::CHANNEL).await?;
    while let Some(notice) = listener.try_recv().await? {
        let Ok(value) = serde_json::from_str::<Value>(notice.payload()) else {
            continue;
        };
        if !matches!(
            value["name"].as_str(),
            Some("document.create" | "document.update")
        ) {
            continue;
        }
        let Some(id) = value["data"]["id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            continue;
        };
        let mut tx = pool.begin().await?;
        refresh(&mut tx, Some(id), None).await?;
        tx.commit().await?;
    }
    Ok(())
}

pub(super) async fn serve(pool: &PgPool, shutdown: &CancellationToken) {
    loop {
        tokio::select! {
            _ = shutdown.cancelled()=>return,
            result=listen(pool)=>if result.is_err(){tracing::warn!("Memory Document notification listener failed");}
        }
        tokio::select! {
            _=shutdown.cancelled()=>return,
            _=tokio::time::sleep(Duration::from_secs(5))=>{}
        }
    }
}
