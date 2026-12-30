//! Owner branches for the common Document library. Only readable metadata is counted.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use caseless::Caseless;
use serde::Serialize;
use sqlx::{Postgres, Transaction};

use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::live_acl::Reader;

#[derive(Serialize, sqlx::FromRow)]
struct AgentBranch {
    id: i32,
    title: String,
    has_avatar: bool,
    keywords: Vec<String>,
    document_count: i64,
    without_keywords_count: i64,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/library/agents", get(catalogue))
}

async fn catalogue(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<AgentBranch>>, ApiError> {
    let (mut tx, reader) = read_scope(&state, &actor, &headers).await?;
    let acl = super::live_acl::catalogue_rights();
    let sql = include_str!("agent_library.sql").replace("/* catalogue rights */", &acl);
    let mut groups: Vec<AgentBranch> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(chrono::Utc::now())
        .bind(actor.user.id)
        .bind(None::<i32>) // include all managed Agents, as well as the human
        .bind(false) // Process definitions do not belong in this catalogue
        .bind(reader.global)
        .bind(true)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let fold = |word: &str| word.chars().default_case_fold().collect::<String>();
    for group in &mut groups {
        group
            .keywords
            .sort_by_cached_key(|word| (fold(word), word.clone()));
    }
    groups.sort_by_cached_key(|group| (fold(&group.title), group.id));
    Ok(Json(groups))
}

pub(super) async fn read_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, Reader), ApiError> {
    // Permission and facet results share one live PostgreSQL snapshot.
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let Some(reader) = Reader::load(&mut tx, actor).await? else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Document access denied.",
                    "Accès aux documents refusé.",
                    "无权访问文档。",
                ],
            ),
        ));
    };
    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
    Ok((tx, reader))
}

#[cfg(test)]
#[path = "tests/agent_library/mod.rs"]
pub(super) mod tests;
