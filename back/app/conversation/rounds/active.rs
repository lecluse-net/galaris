use super::*;
use axum::extract::{Query, rejection::QueryRejection};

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
    for code in ["WORK_ACCESS", "PROCESS_READ"] {
        if !authorize::check_any_in(&mut *tx, &actor, &[code]).await? {
            return Err(authorize::missing_privileges(&headers, &[code]));
        }
    }
    let Path(agent) = path.map_err(|_| invalid(&headers))?;
    let Query(q) = query.map_err(|_| invalid(&headers))?;
    let page = q.page.unwrap_or(1);
    let size = q.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid(&headers));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    let visible:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))")
        .bind(agent).bind(actor.user.id).bind(global).fetch_one(&mut *tx).await?;
    if !visible {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }
    let sql = include_str!("active.sql")
        .replace("/* runs */", &crate::app::process::active_round_runs_sql());
    let result: Value = sqlx::query_scalar(&sql)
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
