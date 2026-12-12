//! Metadata choices visible to a single selected Agent.

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use caseless::Caseless;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::{agent_library::read_scope, live_acl};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/keywords", get(keywords))
        .route("/api/documents/folders", get(folders))
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
    #[serde(default)]
    details: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Folders {
    Names(Vec<String>),
    Detailed(Vec<Folder>),
}

#[derive(Serialize)]
struct Folder {
    path: String,
    kind: &'static str,
    shared: bool,
}

fn fold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

async fn scoped(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<(Transaction<'static, Postgres>, bool, Agent), ApiError> {
    let (mut tx, global) = read_scope(state, actor, headers).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "Invalid document Agent query.",
                    "Requête documentaire de l’agent invalide.",
                    "无效的智能体文档查询。",
                ],
            ),
        )
    };
    let Query(query) = query.map_err(|_| invalid())?;
    if query.agent_id < 1 {
        return Err(invalid());
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
    )
    .bind(query.agent_id)
    .bind(actor.user.id)
    .bind(global)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }
    Ok((tx, global, query))
}

fn visible_query(projection: &str) -> String {
    format!(
        "WITH candidates_for_read AS MATERIALIZED (
           SELECT d.id,d.document_format,d.owner_agent_id,d.owner_user_id,d.share_id,
                  d.read_only,s.global_access,s.group_access,false AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
             AND d.document_format NOT IN ('dataset','process')
             AND (d.valid_from IS NULL OR d.valid_from<=$1)
             AND (d.valid_until IS NULL OR d.valid_until>$1)
         ), visible AS MATERIALIZED (
           SELECT candidate.id,candidate.global_access FROM candidates_for_read candidate
           JOIN LATERAL ({}) acl ON acl.allowed
         )
         SELECT {projection} FROM visible v JOIN public.documents d ON d.id=v.id",
        live_acl::candidate_subquery()
    )
}

async fn keywords(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<Json<Vec<String>>, ApiError> {
    let (mut tx, global, query) = scoped(&state, &actor, &headers, query).await?;
    let sql = visible_query("DISTINCT btrim(k.value)");
    let mut keys: Vec<String> = sqlx::query_scalar(&format!(
        "{sql} CROSS JOIN LATERAL jsonb_array_elements_text(d.keywords) k(value)
         WHERE btrim(k.value)<>''"
    ))
    .bind(chrono::Utc::now())
    .bind(actor.user.id)
    .bind(query.agent_id)
    .bind(false)
    .bind(global)
    .bind(false)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    keys = keys
        .into_iter()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    keys.sort_by_cached_key(|value| fold(value));
    Ok(Json(keys))
}

async fn folders(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<Json<Folders>, ApiError> {
    let (mut tx, global, query) = scoped(&state, &actor, &headers, query).await?;
    let details = crate::core::http::query_flag(query.details.as_deref())?.unwrap_or_default();
    let fields = if details {
        "d.metadata->'document_path',
         (d.visibility='public' OR v.global_access>0 OR (
            SELECT count(*) FROM (
                SELECT d.owner_agent_id AS agent_id WHERE d.owner_agent_id IS NOT NULL
                UNION SELECT g.agent_id FROM public.share_grants g
                WHERE g.share_id=d.share_id AND g.agent_id IS NOT NULL
            ) readers
         )>1)"
    } else {
        "d.metadata->'document_path',false"
    };
    let sql = format!(
        "{} WHERE d.metadata ? 'document_path'",
        visible_query(fields)
    );
    let rows: Vec<(Value, bool)> = sqlx::query_as(&sql)
        .bind(chrono::Utc::now())
        .bind(actor.user.id)
        .bind(query.agent_id)
        .bind(false)
        .bind(global)
        .bind(false)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    if details {
        let mut paths = BTreeMap::<String, bool>::new();
        for (raw, shared) in rows {
            let Some(raw) = raw.as_str() else { continue };
            let normalized = raw.replace('\\', "/");
            let parts: Vec<_> = normalized
                .split('/')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if parts.iter().any(|part| matches!(*part, "." | "..")) {
                continue;
            }
            for depth in 1..=parts.len() {
                *paths.entry(parts[..depth].join("/")).or_default() |= shared;
            }
        }
        let mut folders: Vec<_> = paths
            .into_iter()
            .map(|(path, shared)| Folder {
                path,
                kind: "custom",
                shared,
            })
            .collect();
        folders.sort_by_cached_key(|folder| fold(&folder.path));
        Ok(Json(Folders::Detailed(folders)))
    } else {
        let mut names: Vec<_> = rows
            .iter()
            .filter_map(|(raw, _)| raw.as_str())
            .map(|raw| raw.trim().trim_matches('/'))
            .filter(|raw| !raw.is_empty())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        names.sort_by_cached_key(|name| fold(name));
        Ok(Json(Folders::Names(names)))
    }
}
