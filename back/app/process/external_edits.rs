//! Administrative links to a remote workflow. Edits never contact the engine.
//! Native definitions can only be archived through this legacy HTTP surface.
use axum::{
    Json, Router,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{post, put},
};
use serde::Deserialize;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::external_definitions::{Definition, FIELDS, missing_agent};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

type Tx = Transaction<'static, Postgres>;
const ADMIN: &[&str] = &["PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/definitions", post(create))
        .route(
            "/api/processes/definitions/{process_id}",
            put(update).delete(remove),
        )
}

#[derive(Deserialize, FromRow, PartialEq, Clone)]
struct Link {
    agent_id: Option<i32>,
    service_id: i32,
    engine_process_id: String,
    label: String,
    description: Option<String>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Changes {
    #[serde(deserialize_with = "present")]
    agent_id: Option<Option<i32>>,
    #[serde(deserialize_with = "present")]
    service_id: Option<Option<i32>>,
    #[serde(deserialize_with = "present")]
    engine_process_id: Option<Option<String>>,
    #[serde(deserialize_with = "present")]
    label: Option<Option<String>>,
    #[serde(deserialize_with = "present")]
    description: Option<Option<String>>,
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn validate(link: &Link) -> Result<(), ApiError> {
    for (field, text) in [
        ("engine_process_id", &link.engine_process_id),
        ("label", &link.label),
    ] {
        if !(1..=255).contains(&text.chars().count()) || text.contains('\0') {
            return Err(ApiError::body_validation(
                field,
                "value_error",
                "Expected 1 to 255 characters",
            ));
        }
    }
    if link.description.as_ref().is_some_and(|s| s.contains('\0')) {
        return Err(invalid("Invalid description"));
    }
    Ok(())
}

async fn begin(state: &AppState, actor: &Actor, headers: &HeaderMap) -> Result<Tx, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_identity(&mut tx, headers).await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, ADMIN).await? {
        return Err(authorize::missing_privileges(headers, ADMIN));
    }
    Ok(tx)
}

async fn agent_scope(
    tx: &mut Tx,
    actor: &Actor,
    headers: &HeaderMap,
    id: Option<i32>,
    assigning: bool,
) -> Result<(), ApiError> {
    let Some(id) = id else { return Ok(()) };
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    if global && !assigning {
        return Ok(());
    }
    let managed = sqlx::query_scalar::<_, bool>(
        "SELECT coalesce(user_id=$2,false) FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE"
    ).bind(id).bind(actor.user.id).fetch_optional(&mut **tx).await?;
    if !global && managed != Some(true) {
        return Err(missing_agent(headers));
    }
    if managed.is_none() {
        return Err(invalid(localized(
            headers,
            ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
        )));
    }
    Ok(())
}

async fn service(
    tx: &mut Tx,
    id: i32,
    headers: &HeaderMap,
    creating: bool,
) -> Result<(), ApiError> {
    let code: String = sqlx::query_scalar("SELECT code FROM public.services WHERE id=$1 FOR SHARE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| {
            invalid(localized(
                headers,
                [
                    "Process service not found.",
                    "Service de processus introuvable.",
                    "未找到流程服务。",
                ],
            ))
        })?;
    match code.as_str() {
        "n8n" | "fake" => Ok(()),
        "galaris" => Err(invalid(if creating {
            "Create internal BPMN definitions through the Process contract"
        } else {
            "Internal definitions are created through their Process contract"
        })),
        _ => Err(invalid(format!(
            "{} {code}",
            localized(
                headers,
                [
                    "Process engine is not configured:",
                    "Moteur de processus non configuré :",
                    "流程引擎未配置："
                ]
            )
        ))),
    }
}

// The partial unique index serializes concurrent links. Any conflict also
// rolls back the private share created for the losing request.
fn write_error(error: sqlx::Error, headers: &HeaderMap) -> ApiError {
    if error.as_database_error().and_then(|e| e.constraint())
        == Some("uq_process_definitions_active_engine_process")
    {
        invalid(localized(
            headers,
            [
                "This engine process is already linked to Galaris.",
                "Ce processus du moteur est déjà lié à Galaris.",
                "该引擎流程已关联到 Galaris。",
            ],
        ))
    } else {
        error.into()
    }
}

#[derive(FromRow)]
struct Current {
    #[sqlx(flatten)]
    link: Link,
    native: bool,
}

async fn current(
    tx: &mut Tx,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<Current, ApiError> {
    let record: Current = sqlx::query_as(
        "SELECT agent_id,service_id,engine_process_id,label,description,code IS NOT NULL AS native
         FROM public.process_definitions
         WHERE id=$1 AND deleted_at IS NULL AND (code IS NULL OR bpmn_xml IS NOT NULL) FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Process not found", "Processus introuvable", "未找到流程"],
            ),
        )
    })?;
    // PROCESS_ADMIN grants native definition management, even for an orphan.
    if !record.native {
        agent_scope(tx, actor, headers, record.link.agent_id, false).await?;
    }
    Ok(record)
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Json<Link>, JsonRejection>,
) -> Result<(StatusCode, Json<Definition>), ApiError> {
    let Json(link) = input.map_err(|_| invalid("Invalid process definition"))?;
    validate(&link)?;
    let mut tx = begin(&state, &actor, &headers).await?;
    agent_scope(&mut tx, &actor, &headers, link.agent_id, true).await?;
    service(&mut tx, link.service_id, &headers, true).await?;
    let result = sqlx::query_as(&format!(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind,created_by,updated_by)
            VALUES($1,'process',$2,$2) RETURNING id
         )
         INSERT INTO public.process_definitions AS d
           (share_id,share_kind,created_by,updated_by,agent_id,service_id,engine_process_id,label,description)
         SELECT id,'process',$2,$2,$3,$4,$5,$6,$7 FROM config RETURNING {FIELDS}"
    ))
    .bind(Uuid::new_v4())
    .bind(actor.user.id)
    .bind(link.agent_id)
    .bind(link.service_id)
    .bind(link.engine_process_id)
    .bind(link.label)
    .bind(link.description)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| write_error(e, &headers))?;
    crate::core::events::Fact::ProcessDefinitionCreated.commit(tx).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<i32>, PathRejection>,
    input: Result<Json<Changes>, JsonRejection>,
) -> Result<Json<Definition>, ApiError> {
    let Path(id) = path.map_err(|_| invalid("Invalid process_id"))?;
    let Json(changes) = input.map_err(|_| invalid("Invalid process definition"))?;
    let mut tx = begin(&state, &actor, &headers).await?;
    let record = current(&mut tx, &actor, &headers, id).await?;
    if record.native {
        return Err(invalid(
            "Internal definitions are edited through their Process contract",
        ));
    }
    let mut link = record.link.clone();
    if let Some(agent) = changes.agent_id {
        if agent.is_some_and(|id| id <= 0) {
            return Err(invalid("Invalid agent_id"));
        }
        agent_scope(&mut tx, &actor, &headers, agent, true).await?;
        link.agent_id = agent;
    }
    if let Some(id) = changes.service_id {
        link.service_id = id.ok_or_else(|| invalid("service_id cannot be null"))?;
        if link.service_id <= 0 {
            return Err(invalid("Invalid service_id"));
        }
        service(&mut tx, link.service_id, &headers, false).await?;
    }
    if let Some(value) = changes.engine_process_id {
        link.engine_process_id =
            value.ok_or_else(|| invalid("engine_process_id cannot be null"))?;
    }
    if let Some(value) = changes.label {
        link.label = value.ok_or_else(|| invalid("label cannot be null"))?;
    }
    if let Some(value) = changes.description {
        link.description = value;
    }
    validate(&link)?;
    let changed = link != record.link;
    let result = if !changed {
        sqlx::query_as(&format!(
            "SELECT {FIELDS} FROM public.process_definitions d WHERE id=$1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_as(&format!(
            "UPDATE public.process_definitions d SET agent_id=$2,service_id=$3,engine_process_id=$4,
             label=$5,description=$6,updated_by=$7,updated_at=now() WHERE id=$1 RETURNING {FIELDS}"
        ))
        .bind(id)
        .bind(link.agent_id)
        .bind(link.service_id)
        .bind(link.engine_process_id)
        .bind(link.label)
        .bind(link.description)
        .bind(actor.user.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| write_error(e, &headers))?
    };
    crate::core::events::Fact::ProcessDefinitionUpdated
        .commit_if(tx, changed)
        .await?;
    Ok(Json(result))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<i32>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path(id) = path.map_err(|_| invalid("Invalid process_id"))?;
    let mut tx = begin(&state, &actor, &headers).await?;
    let record = current(&mut tx, &actor, &headers, id).await?;
    let sql = if record.native {
        "UPDATE public.process_definitions SET archived=true,updated_by=$2,updated_at=now() WHERE id=$1 AND NOT archived"
    } else {
        "UPDATE public.process_definitions SET deleted_by=$2,deleted_at=now(),updated_at=coalesce(updated_at,now()) WHERE id=$1"
    };
    sqlx::query(sql)
        .bind(id)
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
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
    use serde_json::{Value, json};
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('fake','Synthetic engine','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='fake'")
        .fetch_one(pool)
        .await
        .unwrap();
    let url = format!("{api}/processes/definitions");
    let workflow = Uuid::new_v4().to_string();
    let data = json!({"agent_id":agent,"service_id":service,"engine_process_id":workflow,"label":"Synthetic","description":"Example"});
    let post = |token: &str| client.post(&url).bearer_auth(token).json(&data).send();
    assert_eq!(post(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(post(editor).await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = post(owner).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let link = response.json::<Value>().await.unwrap();
    let id = link["id"].as_i64().unwrap() as i32;
    assert_eq!(
        post(owner).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let item = format!("{url}/{id}");
    let put = |token: &str, body: Value| client.put(&item).bearer_auth(token).json(&body).send();
    assert_eq!(
        put(editor, json!({"agent_id":null}))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for invalid in [
        json!({"service_id":null}),
        json!({"code":"internal"}),
        json!({"label":""}),
    ] {
        assert_eq!(
            put(owner, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let edited = put(owner, json!({"description":null,"label":"Changed"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(edited["agent_id"], agent);
    assert_eq!(edited["engine_process_id"], workflow);
    assert_eq!(edited["description"], Value::Null);
    assert_eq!(edited["label"], "Changed");
    let delete = |token: &str| client.delete(&item).bearer_auth(token).send();
    assert_eq!(
        delete(editor).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        delete(owner).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(delete(owner).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert!(sqlx::query_scalar::<_,bool>("SELECT d.deleted_at IS NOT NULL AND d.deleted_by=d.created_by
        AND d.label='Changed' AND d.description IS NULL AND c.resource_kind='process'
        FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id WHERE d.id=$1")
        .bind(id).fetch_one(pool).await.unwrap());

    let native: i32 = sqlx::query_scalar(
        "WITH config AS (
         INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
       ) INSERT INTO public.process_definitions(service_id,engine_process_id,label,agent_id,
            code,bpmn_xml,share_id,share_kind)
         SELECT $2,$3,'Synthetic native',$4,$3,'<fixture/>',id,'process' FROM config RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(service)
    .bind(&workflow)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let native_url = format!("{url}/{native}");
    assert_eq!(
        client
            .put(&native_url)
            .bearer_auth(owner)
            .json(&json!({"label":"Rejected"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        client
            .delete(&native_url)
            .bearer_auth(owner)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT archived AND deleted_at IS NULL AND label='Synthetic native' AND bpmn_xml='<fixture/>' FROM public.process_definitions WHERE id=$1")
        .bind(native).fetch_one(pool).await.unwrap());
}
