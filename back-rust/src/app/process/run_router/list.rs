//! Human administration page. The launcher must be managed even when a
//! separate sharing grant permits direct inspection of a native run.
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
    if page < 1 || !(1..=500).contains(&size) || search.chars().count() > 255 {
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
    if !authorize::check_any_in(&mut *db, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let global = authorize::check_any_in(&mut *db, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *db, &actor, &["PROCESS_ADMIN"]).await?;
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
        "d.deleted_at IS NULL AND ($3 OR r.launcher_agent_id IN (SELECT id FROM principals))
         AND ($1::integer IS NULL OR r.launcher_agent_id = $1)
         AND ($6::integer IS NULL OR r.process_id = $6)
         AND ($7::text IS NULL OR d.engine_process_id = $7)
         AND ($8::text IS NULL OR r.status = $8)
         AND ($9::boolean IS NULL OR (r.status NOT IN ('success','error','cancelled')) = $9)
         AND ($10::timestamptz IS NULL OR r.created_at >= $10)
         AND ($11::timestamptz IS NULL OR r.created_at <= $11)
         AND ($12::text IS NULL OR r.id::text ILIKE $12 OR r.status ILIKE $12
              OR r.engine_run_id ILIKE $12 OR d.engine_process_id ILIKE $12 OR d.label ILIKE $12)",
    );
    let sql = format!(
        "WITH visible AS ({visible}), selected AS (
             SELECT id FROM visible ORDER BY {sort} {direction}, id {direction} OFFSET $13 LIMIT $14
         ), summaries AS (
             SELECT {RUN_FIELDS} FROM selected s JOIN public.process_runs r ON r.id=s.id
             JOIN public.process_definitions d ON d.id=r.process_id {LAUNCHER}
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(to_jsonb(row_data) ORDER BY {sort} {direction}, id {direction}), '[]'::jsonb)
         FROM summaries row_data"
    );
    let (total, mut items): (i64, Value) = sqlx::query_as(&sql)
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
