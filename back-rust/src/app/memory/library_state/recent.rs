//! Metadata-only activity for the home page across all managed agents.
use super::*;
use crate::core::authorize;

#[derive(Deserialize)]
pub(super) struct RecentQuery {
    limit: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct RecentMemory {
    id: Uuid,
    title: String,
    created_at: DateTime<Utc>,
}

pub(super) async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<RecentQuery>, QueryRejection>,
) -> Result<Json<Vec<RecentMemory>>, ApiError> {
    let mut db = state.pool.begin().await?;
    require_read(&mut db, &actor, &headers).await?;
    let limit = query
        .ok()
        .map(|query| query.limit.unwrap_or(8))
        .filter(|limit| (1..=50).contains(limit))
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Memory limit."))?;
    let global =
        authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let items = sqlx::query_as::<_, RecentMemory>(include_str!("recent.sql"))
        .bind(actor.user.id)
        .bind(global)
        .bind(limit)
        .fetch_all(&mut *db)
        .await?;
    db.commit().await?;
    Ok(Json(items))
}
