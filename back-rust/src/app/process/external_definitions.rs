//! Management reads for the external Process catalogue. The legacy detail
//! endpoint also accepts native IDs, subject to the live definition ACL.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection};

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/definitions", get(list))
        .route("/api/processes/definitions/{process_id}", get(detail))
}

#[derive(Deserialize)]
struct Filter {
    agent_id: Option<i32>,
}

#[derive(FromRow, Serialize)]
pub(super) struct Definition {
    id: i32,
    agent_id: Option<i32>,
    service_id: i32,
    engine_process_id: String,
    label: String,
    description: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

pub(super) const FIELDS: &str = "d.id, d.agent_id, d.service_id, d.engine_process_id,
    d.label, d.description, d.created_at, d.updated_at";

async fn global_access(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<bool, ApiError> {
    if !authorize::check_any_in(&mut *db, actor, READ).await? {
        return Err(authorize::missing_privileges(headers, READ));
    }
    Ok(authorize::check_any_in(db, actor, &["AGENT_MANAGE_ALL"]).await?)
}

pub(super) fn missing_agent(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
        ),
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    filter: Result<Query<Filter>, QueryRejection>,
) -> Result<Json<Vec<Definition>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent_id");
    let Query(Filter { agent_id }) = filter.map_err(|_| invalid())?;
    if agent_id.is_some_and(|id| id <= 0) {
        return Err(invalid());
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let global = global_access(&mut tx, &actor, &headers).await?;
    if let Some(id) = agent_id
        && !global
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.agents
             WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL)",
        )
        .bind(id)
        .bind(actor.user.id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(missing_agent(&headers));
    }
    // Python applies the 500-row cap before excluding native definitions.
    let rows = sqlx::query_as(&format!(
        "SELECT {FIELDS} FROM (
             SELECT {FIELDS}, d.code FROM public.process_definitions d
             WHERE d.deleted_at IS NULL AND ($1::int IS NULL OR d.agent_id=$1)
               AND ($2 OR d.agent_id IS NULL OR d.agent_id IN
                    (SELECT id FROM public.agents WHERE user_id=$3 AND deleted_at IS NULL))
             ORDER BY d.label LIMIT 500
         ) d WHERE d.code IS NULL ORDER BY d.label"
    ))
    .bind(agent_id)
    .bind(global)
    .bind(actor.user.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Path<i32>, PathRejection>,
) -> Result<Json<Definition>, ApiError> {
    let Path(id) =
        input.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process_id"))?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let global = global_access(&mut tx, &actor, &headers).await?;
    let admin = authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    #[derive(FromRow)]
    struct Scoped {
        #[sqlx(flatten)]
        definition: Definition,
        in_scope: bool,
    }
    let row: Scoped = sqlx::query_as(&format!(
        "{PRINCIPALS} SELECT {FIELDS},
             (d.code IS NOT NULL OR d.agent_id IS NULL OR $3 OR d.agent_id IN
                (SELECT id FROM principals)) AS in_scope
         FROM public.process_definitions d {SHARE_CONFIG}
         WHERE d.id=$1 AND d.deleted_at IS NULL
           AND (d.code IS NULL OR (d.bpmn_xml IS NOT NULL AND {NATIVE_ACL}))"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Process not found", "Processus introuvable", "未找到流程"],
            ),
        )
    })?;
    if !row.in_scope {
        return Err(missing_agent(&headers));
    }
    tx.commit().await?;
    Ok(Json(row.definition))
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    agent: i32,
    owner: &str,
    editor: &str,
    denied: &str,
) {
    use serde_json::Value;
    let marker = uuid::Uuid::new_v4();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic','','{}') RETURNING id",
    )
    .bind(format!("definitions-{marker}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let mut ids = Vec::new();
    for (name, managed, native) in [
        ("assigned", Some(agent), false),
        ("public", None, false),
        ("native", Some(agent), true),
    ] {
        let id: i32 = sqlx::query_scalar(
            "WITH config AS (
                INSERT INTO public.share_configs(id,resource_kind)
                VALUES($1,'process') RETURNING id
             )
             INSERT INTO public.process_definitions(service_id,engine_process_id,label,agent_id,
                 code,bpmn_xml,share_id,share_kind)
             SELECT $2,$3,$3,$4,CASE WHEN $5 THEN $3 END,
                    CASE WHEN $5 THEN '<fixture/>' END,id,'process' FROM config RETURNING id",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(service)
        .bind(format!("{name}-{marker}"))
        .bind(managed)
        .bind(native)
        .fetch_one(pool)
        .await
        .unwrap();
        ids.push(id);
    }
    let get = |suffix: &str, token: &str| {
        client
            .get(format!("{api}/processes/definitions{suffix}"))
            .bearer_auth(token)
            .send()
    };
    let filter = format!("?agent_id={agent}");
    assert_eq!(
        get("", denied).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get("?agent_id=0", owner).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get(&filter, editor).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let list = get(&filter, owner)
        .await
        .unwrap()
        .json::<Vec<Value>>()
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], ids[0]);
    let others = get("", editor)
        .await
        .unwrap()
        .json::<Vec<Value>>()
        .await
        .unwrap();
    assert!(others.iter().any(|row| row["id"] == ids[1]));
    assert!(
        !others
            .iter()
            .any(|row| row["id"] == ids[0] || row["id"] == ids[2])
    );
    for id in [ids[0], ids[2]] {
        let suffix = format!("/{id}");
        assert_eq!(
            get(&suffix, editor).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let result = get(&suffix, owner)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(result["id"], id);
        assert!(result.get("bpmn_xml").is_none());
    }
    sqlx::query("UPDATE public.process_definitions SET deleted_at=now() WHERE service_id=$1")
        .bind(service)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(&format!("/{}", ids[0]), owner).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}
