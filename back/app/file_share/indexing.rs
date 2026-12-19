//! Shared HTTP controls and standalone background maintenance of the file catalogue.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::dream::events;
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};

mod history;
mod known;
mod projection;
mod repair;
mod start;
mod traversal;
pub(crate) use traversal::FileTraversal;

#[derive(Clone, Debug, sqlx::FromRow)]
struct Scope {
    connection_id: i32,
    agent_id: i32,
    stamp: String,
    runtime: String,
    started_at: chrono::DateTime<chrono::Utc>,
    scheme: String,
}

// A provider may return the same entry twice. Keep one fact per resource
// and operation, including for direct actions that have no durable ledger.
#[derive(Default)]
struct Facts(std::collections::BTreeSet<(&'static str, Uuid)>);

impl Facts {
    fn add(&mut self, kind: &'static str, id: Uuid) {
        self.0.insert((kind, id));
    }

    fn record(self, batch: &mut events::Batch, operation: Uuid, scope: &Scope) {
        for (kind, id) in self.0 {
            batch.record_index(kind, operation, id, scope.agent_id, scope.connection_id, &scope.stamp);
        }
    }
}

pub(crate) async fn index_binding_current(
    db: &mut sqlx::PgConnection, agent: i32, connection: i32, stamp: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(concat!(
        include_str!("live_bindings.sql"),
        "SELECT EXISTS(SELECT FROM live_bindings b JOIN agents a ON a.id=b.agent_id
           WHERE b.connection_id=$2 AND b.binding_stamp=$3 AND a.deleted_at IS NULL)"
    ))
    .bind(agent)
    .bind(connection)
    .bind(stamp)
    .fetch_one(db)
    .await
}

pub(crate) async fn serve_index_maintenance(
    state: AppState,
    engine: events::Engine,
    shutdown: tokio_util::sync::CancellationToken,
) {
    use std::time::Duration;
    let repairs = async {
        let mut clock = crate::app::signals::FILE_REPAIR.clock(Duration::from_secs(2));
        loop {
            clock.tick().await;
            match tokio::time::timeout(Duration::from_secs(90), repair::tick(&state, &engine, None)).await {
                Ok(Ok(true)) => {
                    crate::app::signals::FILE_CHECK.wake();
                    clock.retry();
                }
                Ok(Ok(false)) => clock.deadline(sqlx::query_scalar(
                    "SELECT min(next_attempt_at) FROM public.file_observation_repairs WHERE status='pending'"
                ).fetch_one(&state.pool).await),
                _ => {
                    tracing::warn!("File catalogue repair awaits retry");
                    clock.retry();
                }
            }
        }
    };
    let known = async {
        let mut clock = crate::app::signals::FILE_CHECK.clock(Duration::from_secs(2));
        loop {
            clock.tick().await;
            match tokio::time::timeout(Duration::from_secs(90), known::refresh(&state, &engine, None)).await {
                Ok(Ok(false)) => clock.after(Duration::from_secs(30)),
                Ok(Ok(true)) => clock.retry(),
                _ => {
                    tracing::warn!("File catalogue refresh awaits retry");
                    clock.retry();
                }
            }
        }
    };
    let history = async {
        let mut timer = tokio::time::interval(Duration::from_secs(3600));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if !matches!(
                tokio::time::timeout(Duration::from_secs(90), history::tick(&state.pool)).await,
                Ok(Ok(()))
            ) {
                tracing::warn!("File catalogue history maintenance awaits retry");
            }
        }
    };
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {},
        _ = repairs => {},
        _ = known => {},
        _ = history => {},
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/file-share/indexing",
            get(progress).post(start::create),
        )
        .route("/api/file-share/indexing/{run_id}/cancel", post(cancel))
        .route("/api/file-share/indexing/repairs/retry", post(retry))
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}

#[derive(Deserialize)]
struct Page {
    agent_id: i32,
    page: Option<i64>,
    page_size: Option<i64>,
}

fn invalid_query(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid indexing parameters",
                "Paramètres d’indexation invalides",
                "索引参数无效",
            ],
        ),
    )
}

async fn progress(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let size = query.page_size.unwrap_or(50);
    let page = query.page.unwrap_or(1);
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid_query(&headers));
    }
    let offset = (page - 1)
        .checked_mul(size)
        .ok_or_else(|| invalid_query(&headers))?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &["FILE_INDEX_ACCESS", "FILE_INDEX_RUN"],
    )
    .await?;
    let result = sqlx::query_scalar(include_str!("indexing/progress.sql"))
        .bind(query.agent_id)
        .bind(size)
        .bind(offset)
        .fetch_one(&mut *db)
        .await?;
    db.commit().await?;
    Ok(Json(result))
}

async fn cancel(
    State(state): State<AppState>,
    context: events::Context,
    actor: Actor,
    headers: HeaderMap,
    Path(run): Path<String>,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let run = Uuid::parse_str(&run).map_err(|_| {
        ApiError::path_validation("run_id", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &["FILE_INDEX_RUN"],
    )
    .await?;
    let row: Option<(String, Option<i32>, String)> = sqlx::query_as(
        "SELECT status,connection_id,binding_stamp FROM public.file_index_runs
         WHERE id=$1 AND agent_id=$2 FOR UPDATE",
    )
    .bind(run)
    .bind(query.agent_id)
    .fetch_optional(&mut *db)
    .await?;
    let mut batch = events::Batch::new(context);
    match row {
        None => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    [
                        "Index run not found",
                        "Indexation introuvable",
                        "找不到索引任务",
                    ],
                ),
            ));
        }
        Some((status, connection, stamp)) if matches!(status.as_str(), "queued" | "running" | "retry") => {
            sqlx::query(
                "UPDATE public.file_index_runs SET status='cancelled', updated_at=clock_timestamp()
                 WHERE id=$1 AND agent_id=$2",
            )
            .bind(run)
            .bind(query.agent_id)
            .execute(&mut *db)
            .await?;
            if let Some(connection) = connection {
                batch.record_index(events::INDEX_CANCELLED, run, run, query.agent_id, connection, &stamp);
            }
        }
        Some(_) => {} // A repeated cancellation acknowledges the unchanged terminal result.
    }
    batch.commit(db).await?;
    Ok(Json(json!({"cancelled": true})))
}

async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &["FILE_INDEX_RUN"],
    )
    .await?;
    let count = sqlx::query(
        "UPDATE public.file_observation_repairs
         SET status='pending', attempts=0, next_attempt_at=statement_timestamp(), error_type=NULL
         WHERE agent_id=$1 AND status='error'",
    )
    .bind(query.agent_id)
    .execute(&mut *db)
    .await?
    .rows_affected();
    if count > 0 {
        super::observations::wake_repair(&mut db).await?;
    }
    db.commit().await?;
    Ok(Json(json!({"retried": count})))
}

#[cfg(test)]
mod tests;
