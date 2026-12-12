//! Native run history, including runs dispatched before the Rust cutover.
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::run_access::visible_run_projection;
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/runs", get(list))
}

#[derive(Deserialize)]
struct Filters {
    code: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid process run pagination",
        )
    };
    let Query(filters) = query.map_err(|_| invalid())?;
    let page = filters.page.unwrap_or(1);
    let limit = filters.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(limit).ok_or_else(invalid)?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;

    // Keep the ACL-filtered set narrow. Read large results only for the selected
    // page and truncate previews in characters before transferring them.
    let visible = visible_run_projection(
        "r.id, r.created_at",
        "",
        "r.engine_code='galaris' AND ($1::text IS NULL OR d.code=$1)",
    );
    let (total, items): (i64, Value) = sqlx::query_as(&format!(
        "WITH visible AS ({visible}), selected AS (
             SELECT id FROM visible ORDER BY created_at DESC, id LIMIT $6 OFFSET $7
         ), entries AS (
             SELECT r.id, r.status, r.engine_code, r.started_at, r.finished_at, r.created_at,
                    coalesce(r.launch_snapshot->'process_label', '\"\"'::jsonb) AS process_label,
                    coalesce(nullif(r.error_message,''), nullif(r.error_code,''),
                             nullif(r.output,'null'::jsonb)::text, '') AS preview
             FROM selected JOIN public.process_runs r ON r.id=selected.id
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(jsonb_build_object(
                    'id', id, 'status', status, 'process_label', process_label,
                    'engine_code', engine_code, 'created_at', created_at,
                    'started_at', started_at, 'finished_at', finished_at,
                    'result_preview', CASE WHEN length(preview)>1200
                        THEN left(preview,1199) || '…' ELSE preview END
                ) ORDER BY created_at DESC, id), '[]'::jsonb)
         FROM entries"
    ))
    .bind(filters.code)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .bind(limit)
    .bind(offset)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "items": items, "total": total, "page": page, "page_size": limit,
    })))
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    native: uuid::Uuid,
    [owner, reader, denied, admin]: [String; 4],
) {
    let code: String = sqlx::query_scalar(
        "SELECT d.code FROM public.process_definitions d
         JOIN public.process_runs r ON r.process_id=d.id WHERE r.id=$1",
    )
    .bind(native)
    .fetch_one(pool)
    .await
    .unwrap();
    let older = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_runs(id, process_id, launcher_agent_id, engine_code,
            correlation_id, callback_token, status, error_message, created_at)
         SELECT $2, process_id, launcher_agent_id, 'galaris', $2::uuid::text,
                'synthetic', 'error', repeat('é',1201), created_at - interval '1 day'
         FROM public.process_runs WHERE id=$1",
    )
    .bind(native)
    .bind(older)
    .execute(pool)
    .await
    .unwrap();
    let get = |root: &str, token: &str, suffix: &str| {
        client
            .get(format!("{root}/internal/runs?code={code}{suffix}"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        get(base, &denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for invalid in ["&page_size=501", "&page=bad", "&page=0"] {
        assert_eq!(
            get(base, &owner, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let history = |root: &str, token: &str, suffix: &str| {
        let response = get(root, token, suffix);
        async move {
            response
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let empty = history(base, &reader, "").await;
    assert_eq!(empty, json!({"page":1,"page_size":50,"total":0,"items":[]}));
    let all = history(base, &owner, "&page_size=%35%30%30").await;
    assert_eq!(all, history(base, &admin, "&page_size=500").await);
    assert_eq!(all["total"], 2);
    assert_eq!(all["items"][0]["id"], native.to_string());
    assert_eq!(all["items"][0]["result_preview"], r#"{"answer": 42}"#);
    assert!(all["items"][0].get("callback_token").is_none());
    let second = history(base, &owner, "&page_size=1&page=2").await;
    assert_eq!(second["items"][0]["id"], older.to_string());
    assert_eq!(second["items"][0]["result_preview"], "é".repeat(1199) + "…");
    let past = history(base, &owner, "&page_size=1&page=3").await;
    assert_eq!(past["total"], 2);
    assert_eq!(past["items"], json!([]));
    sqlx::query("DELETE FROM public.process_runs WHERE id=$1")
        .bind(older)
        .execute(pool)
        .await
        .unwrap();
}
