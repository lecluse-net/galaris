//! A Document owns only the ordered list of canonical URIs. Source access
//! is evaluated independently, even when removing an unavailable attachment.
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    routing::{delete, get},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{classification::denied, live_acl};
use crate::core::{
    events::{self, Fact},
    http::{ApiError, AppState},
    user::{Actor, lock_account_sharing},
    websocket,
};

mod internal_attachments;
mod process;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .merge(internal_attachments::routes())
        .merge(process::routes())
        .route("/api/documents/{document_id}/dataset-attachments", get(list_data).put(add_data))
        .route("/api/documents/{document_id}/dataset-attachments/{dataset_id}", delete(remove_data))
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid attachment request")
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "The Document changed; reload before changing attachments")
}

#[derive(sqlx::FromRow)]
struct Carrier {
    id: Uuid,
    lock_version: i32,
    metadata: Value,
    allowed: bool,
    can_write: bool,
}

impl Carrier {
    async fn open(
        state: &AppState,
        actor: &Actor,
        headers: &HeaderMap,
        id: Uuid,
        agent: Option<i32>,
        resource_agent: Option<i32>,
        write: bool,
    ) -> Result<(Transaction<'static, Postgres>, Self, live_acl::Reader), ApiError> {
        if agent.is_some_and(|id| id < 1) {
            return Err(invalid());
        }
        let missing = || ApiError::new(StatusCode::NOT_FOUND, "Authored Document not found");
        let mut agents: Vec<_> = resource_agent.into_iter().chain(agent).collect();
        agents.sort_unstable();
        agents.dedup();
        let missing_agent = || ApiError::new(StatusCode::NOT_FOUND, "Agent not found");
        let (mut tx, reader) = if write {
            let mut tx = state.pool.begin().await?;
            lock_account_sharing(&mut tx).await?;
            actor.lock_identity(&mut tx, headers).await?;
            let reader = live_acl::Reader::lock(&mut tx, actor).await?
                .filter(|reader| reader.edit).ok_or_else(|| denied(headers))?;
            if !agents.is_empty() && crate::app::agent::lock_managed_managers(
                &mut tx, &agents, actor.user.id, reader.global,
            ).await?.len() != agents.len() {
                return Err(missing_agent());
            }
            super::managed_write::lock_head(&mut tx, id).await?.ok_or_else(missing)?;
            (tx, reader)
        } else {
            let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
            let reader = live_acl::Reader::load(&mut tx, actor).await?.ok_or_else(|| denied(headers))?;
            if !agents.is_empty() && !crate::app::agent::managed_all(
                &mut tx, &agents, actor.user.id, reader.global,
            ).await? {
                return Err(missing_agent());
            }
            (tx, reader)
        };
        let carrier: Self = sqlx::query_as(concat!(
            include_str!("access.sql"),
            " SELECT d.id,d.lock_version,d.metadata,a.allowed,a.can_write
              FROM access a JOIN public.documents d ON d.id=a.id
              WHERE d.document_format IN ('text','html') AND NOT d.deletion_protected"
        ))
        .bind(id).bind(actor.user.id).bind(agent).bind(false).bind(reader.global).bind(false)
        .fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
        if !carrier.allowed || (write && !carrier.can_write) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "Document access denied"));
        }
        Ok((tx, carrier, reader))
    }

    fn manifest(&self, key: &str) -> Result<Vec<&str>, ApiError> {
        let malformed = || ApiError::new(StatusCode::CONFLICT, "Invalid attachment manifest");
        let Some(raw) = self.metadata.get(key) else {
            return Ok(Vec::new());
        };
        let items = raw.as_array().filter(|items| items.len() <= 50).ok_or_else(malformed)?;
        let mut result = Vec::new();
        for item in items {
            let uri = item.as_str().ok_or_else(malformed)?;
            if !result.contains(&uri) {
                result.push(uri);
            }
        }
        Ok(result)
    }

    async fn save(&mut self, db: &mut PgConnection, user: i32) -> Result<(), ApiError> {
        let (version, notice): (i32, Value) = sqlx::query_as(
            "UPDATE public.documents SET metadata=$2,lock_version=lock_version+1,
                    updated_at=clock_timestamp(),updated_by=$3
             WHERE id=$1 AND lock_version<2147483647
             RETURNING lock_version,jsonb_build_object(
                'id',id,'node_kind','document','owner_agent_id',owner_agent_id,'owner_user_id',owner_user_id,
                'revision',revision,'lock_version',lock_version,'media_type',media_type,
                'content_profile','document','content_profile_version',content_profile_version)"
        ).bind(self.id).bind(&self.metadata).bind(user)
        .fetch_optional(&mut *db).await?.ok_or_else(conflict)?;
        self.lock_version = version;
        websocket::notify(db, "document.update", None, notice).await?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct ReadQuery {
    agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct WriteQuery {
    actor_agent_id: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddData {
    dataset_id: Uuid,
    expected_lock_version: i32,
}

#[derive(Deserialize)]
struct RemoveData {
    actor_agent_id: Option<i32>,
    expected_lock_version: i32,
}

async fn list_data(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<Uuid>,
    query: Result<Query<ReadQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid())?;
    data_references(state, actor, headers, id, query.agent_id, None).await
}

async fn add_data(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<Uuid>,
    query: Result<Query<WriteQuery>, QueryRejection>, body: Result<Json<AddData>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid())?;
    let Json(data) = body.map_err(|_| invalid())?;
    data_references(state, actor, headers, id, query.actor_agent_id,
        Some((data.dataset_id, data.expected_lock_version, false))).await
}

async fn remove_data(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path((id,target)): Path<(Uuid,Uuid)>,
    query: Result<Query<RemoveData>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid())?;
    data_references(state, actor, headers, id, query.actor_agent_id,
        Some((target, query.expected_lock_version, true))).await
}

async fn data_references(
    state: AppState, actor: Actor, headers: HeaderMap, id: Uuid, agent: Option<i32>,
    change: Option<(Uuid, i32, bool)>,
) -> Result<Json<Value>, ApiError> {
    if change.is_some_and(|(_, version, _)| version < 1) {
        return Err(invalid());
    }
    let (mut tx, mut document, reader) =
        Carrier::open(&state, &actor, &headers, id, agent, None, change.is_some()).await?;
    let mut ids = Vec::new();
    for uri in document.manifest("dataset_attachments")? {
        let target = uri.strip_prefix("data://").and_then(|id| Uuid::parse_str(id).ok())
            .filter(|id| uri == format!("data://{id}"))
            .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Invalid Dataset attachment reference"))?;
        ids.push(target);
    }
    let mutation = change.filter(|(target, _, remove)| ids.contains(target) == *remove);
    if let Some((target, version, remove)) = mutation {
        if version != document.lock_version {
            return Err(conflict());
        }
        if remove {
            ids.retain(|entry| *entry != target);
        } else {
            ids.push(target);
        }
    }
    let sql = format!(
        "WITH candidate AS (
            SELECT d.id,d.title,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
                   d.read_only,s.global_access,s.group_access,false AS orphan_process
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
            WHERE d.id=ANY($1) AND d.document_format='data' AND d.deleted_at IS NULL
              AND s.deleted_at IS NULL AND s.resource_kind='document'
         )
         SELECT candidate.id,candidate.title FROM candidate CROSS JOIN LATERAL ({}) acl WHERE acl.allowed",
        live_acl::candidate_subquery()
    );
    let visible: Vec<(Uuid,String)> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(&sql)
            .bind(&ids).bind(actor.user.id).bind(None::<i32>).bind(false).bind(reader.global).bind(true)
            .fetch_all(&mut *tx).await?
    };
    if let Some((target, _, remove)) = mutation {
        if !remove && !visible.iter().any(|(id,_)| *id==target) {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "Dataset not found"));
        }
        if ids.len()>50 {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "A Document supports at most 50 attached Datasets"));
        }
        document.metadata["dataset_attachments"] = json!(ids.iter().map(|id| format!("data://{id}")).collect::<Vec<_>>());
        document.save(&mut tx, actor.user.id).await?;
        let fact = if remove { Fact::DocumentDataUnlinked } else { Fact::DocumentDataLinked };
        fact.commit(tx).await?;
        super::after_document_updates(&state.pool, &[id], actor.user.id).await;
    } else {
        tx.commit().await?;
    }
    let items = ids.iter().map(|id| {
        let title = visible.iter().find(|(target, _)| target==id).map(|(_, title)| title);
        json!({"uri":format!("data://{id}"),"title":title,"available":title.is_some()})
    }).collect::<Vec<_>>();
    Ok(Json(json!({"items":items,"lock_version":document.lock_version})))
}
