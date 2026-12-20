use super::*;
use axum::extract::{Query, rejection::QueryRejection};
use std::sync::LazyLock;

static ACTIVE: LazyLock<String> = LazyLock::new(|| {
    include_str!("active.sql").replace("/* runs */", &crate::app::process::active_round_runs_sql())
});

#[derive(Deserialize)]
pub(super) struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
}

pub(super) async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<i32>, PathRejection>,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let grants = authorize::granted_codes_in(
        &mut *tx,
        &actor,
        &["WORK_ACCESS", "PROCESS_READ", "AGENT_MANAGE_ALL", "PROCESS_ADMIN"],
    ).await?;
    authorize::require_all_codes(&grants, &headers, &["WORK_ACCESS", "PROCESS_READ"])?;
    let Path(agent) = path.map_err(|_| invalid(&headers))?;
    let Query(q) = query.map_err(|_| invalid(&headers))?;
    let page = q.page.unwrap_or(1);
    let size = q.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid(&headers));
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    let admin = grants.contains("PROCESS_ADMIN");
    if !crate::app::agent::managed(&mut *tx, agent, actor.user.id, global).await? {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }
    let result: Value = sqlx::query_scalar(ACTIVE.as_str())
        .bind(agent)
        .bind(actor.user.id)
        .bind(global)
        .bind(admin)
        .bind(page)
        .bind(size)
        .bind((page - 1).saturating_mul(size))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(result))
}
