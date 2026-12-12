//! Native definition summaries for the Process picker. Include archived
//! definitions and apply current sharing before both counting and paging.
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/definitions", get(list))
}

#[derive(Deserialize)]
struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid process pagination",
        )
    };
    let Query(query) = query.map_err(|_| invalid())?;
    let page = query.page.unwrap_or(1);
    let limit = query.page_size.unwrap_or(50);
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
    // Count separately from the page so an out-of-range request retains the total.
    let (total, items): (i64, Value) = sqlx::query_as(&format!(
        "{PRINCIPALS}, visible AS (
             SELECT d.id, d.code, d.label AS title, d.archived
             FROM public.process_definitions d
             {SHARE_CONFIG}
             WHERE d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
               AND d.code IS NOT NULL AND {NATIVE_ACL}
         ), entries AS (
             SELECT * FROM visible ORDER BY title, id LIMIT $1 OFFSET $6
         )
         SELECT (SELECT count(*) FROM visible),
                COALESCE(jsonb_agg(entries ORDER BY title, id), '[]'::jsonb)
         FROM entries"
    ))
    .bind(limit)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .bind(offset)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "items": items, "total": total, "page": page, "page_size": limit,
    })))
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    owner: &str,
    editor: &str,
    denied: &str,
    share: uuid::Uuid,
    editor_id: i32,
) {
    use uuid::Uuid;

    let get = |token: &str, query: &str| {
        client
            .get(format!("{api}/processes/internal/definitions{query}"))
            .bearer_auth(token)
            .send()
    };
    let list = |token: &str, query: &str| {
        let response = get(token, query);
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
    assert_eq!(
        get(denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for invalid in ["?page=0", "?page_size=501", "?page_size=bad"] {
        assert_eq!(
            get(owner, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let before = list(editor, "").await;
    assert_eq!(before["page"], 1);
    assert_eq!(before["page_size"], 50);
    let archived = Uuid::new_v4();
    let code = format!("archived-{archived}");
    let id: i32 = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES($1,'process') RETURNING id
         )
         INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
                                               bpmn_xml,owner_user_id,share_id,share_kind,archived)
         SELECT d.service_id,$2,d.label,$2,'<fixture/>',d.owner_user_id,config.id,'process',true
         FROM public.process_definitions d,config WHERE d.share_id=$3 RETURNING id",
    )
    .bind(archived)
    .bind(&code)
    .bind(share)
    .fetch_one(pool)
    .await
    .unwrap();
    let expected = json!({"id": id, "code": code, "title": "Synthetic", "archived": true});
    let owned = list(owner, "?page_size=500").await;
    let items = owned["items"].as_array().unwrap();
    let position = items.iter().position(|row| row == &expected).unwrap();
    assert!(
        items[..position]
            .iter()
            .any(|row| row["code"] == format!("process-sharing-{share}"))
    );
    let page = list(owner, &format!("?page_size=1&page={}", position + 1)).await;
    assert_eq!(page["items"], json!([expected]));
    assert_eq!(page["total"], owned["total"]);
    assert_eq!(list(editor, "").await, before);
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(archived)
        .bind(editor_id)
        .execute(pool)
        .await
        .unwrap();
    let shared = list(editor, "?page_size=500").await;
    assert_eq!(shared["total"], before["total"].as_i64().unwrap() + 1);
    assert!(shared["items"].as_array().unwrap().contains(&expected));
    let beyond = list(editor, "?page=999999&page_size=1").await;
    assert_eq!(beyond["items"], json!([]));
    assert_eq!(beyond["total"], shared["total"]);
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(archived)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(list(editor, "").await, before);
}
