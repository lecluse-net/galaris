//! Human administration page. The launcher must be managed even when a
//! separate sharing grant permits direct inspection of a native run.
use crate::app::process::persistence::run_router as statements;
use std::collections::HashMap;

use axum::extract::Query;
use chrono::{NaiveDate, NaiveDateTime};
use serde_json::json;

use super::*;
use crate::{app::agent::dialogue::lock_human_dialogue_for_role, core::http::query_flag};

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid process run filter",
    )
}

fn date(value: &str) -> Result<DateTime<Utc>, ApiError> {
    if let Ok(date) = DateTime::parse_from_rfc3339(value) {
        return Ok(date.with_timezone(&Utc));
    }
    if let Ok(number) = value.parse::<i64>() {
        return if number.unsigned_abs() > 20_000_000_000 {
            DateTime::from_timestamp_millis(number)
        } else {
            DateTime::from_timestamp(number, 0)
        }
        .ok_or_else(invalid);
    }
    if let Ok(date) = value.parse::<NaiveDate>() {
        return Ok(date.and_time(chrono::NaiveTime::MIN).and_utc());
    }
    value
        .replace(' ', "T")
        .parse::<NaiveDateTime>()
        .map(|date| date.and_utc())
        .map_err(|_| invalid())
}

pub(super) async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let get = |key: &str| query.get(key).map(String::as_str);
    let integer = |key| {
        get(key)
            .map(|s| s.trim().parse::<i32>())
            .transpose()
            .map_err(|_| invalid())
    };
    let agent = integer("agent_id")?;
    let process = integer("process_id")?;
    let page = integer("page")?.unwrap_or(1);
    let size = integer("page_size")?.unwrap_or(50);
    let search = get("search").unwrap_or_default();
    if page < 1 || size < 1 || search.contains('\0') {
        return Err(invalid());
    }
    let pattern = (!search.trim().is_empty()).then(|| format!("%{}%", search.trim()));
    let active = query_flag(get("active"))?;
    let after = get("created_after").map(date).transpose()?;
    let before = get("created_before").map(date).transpose()?;
    let sort = match get("sort_by").unwrap_or("created_at") {
        "status" => "status",
        "launcher_agent_id" => "launcher_agent_id",
        "created_at" => "created_at",
        "finished_at" => "finished_at",
        _ => return Err(invalid()),
    };
    let direction = if query_flag(get("descending"))?.unwrap_or(true) {
        "DESC"
    } else {
        "ASC"
    };

    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let (global, admin) = super::super::run_access::Grants::require(&mut db, &actor, &headers, READ)
        .await?
        .management();
    // Dialogue-only agents can be selected but never expand management scope.
    if let Some(id) = agent
        && !global
        && !lock_human_dialogue_for_role(&mut db, id, actor.user.id, actor.role_id).await?
    {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }
    // Count only authorized keys. Fetch public JSON fields for this page alone.
    let visible = visible_run_projection(
        "r.id, r.status, r.launcher_agent_id, r.created_at, r.finished_at",
        "",
        statements::READ_SELECT_PRINCIPALS,
    );
    let sql = statements::read_select_visible(&visible, &sort, &direction, &RUN_FIELDS, &LAUNCHER);
    let (total, mut items): (i64, Value) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(process)
        .bind(get("workflow_id").filter(|s| !s.is_empty()))
        .bind(get("status").filter(|s| !s.is_empty()))
        .bind(active)
        .bind(after)
        .bind(before)
        .bind(pattern)
        .bind(i64::from(page - 1) * i64::from(size))
        .bind(size)
        .fetch_one(&mut *db)
        .await?;
    db.commit().await?;
    for row in items.as_array_mut().ok_or_else(ApiError::internal)? {
        // Only detail reads report refresh failures.
        row["fresh"] = json!(true);
        row["summary"] = json!(summary(
            row["status"].as_str().unwrap_or_default(),
            &headers
        ));
    }
    Ok(Json(
        json!({"items":items, "total":total, "page":page, "page_size":size}),
    ))
}
