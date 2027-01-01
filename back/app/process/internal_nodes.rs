//! Inspect one occurrence under its run's current permissions. A parent's
//! visibility never transfers to the runs referenced by its attempts.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

#[cfg(all(test, galaris_server))]
#[path = "tests/internal_nodes/mod.rs"]
mod tests;
#[cfg(all(test, galaris_server))]
pub(super) use tests::verify;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/runs/{id}/nodes/{node}",
        get(inspect),
    )
}

#[derive(Deserialize)]
struct Filters {
    agent_id: Option<i32>,
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid node occurrence query",
        )
    };
    let Path((run, node)) = path.map_err(|_| invalid())?;
    let Query(Filters { agent_id }) = filters.map_err(|_| invalid())?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let super::run_access::AuthorizedRun { global, admin, .. } = super::run_access::require_run(
        &mut tx, &actor, &headers, run, agent_id, super::run_access::Access::Read,
    )
    .await?;
    let access = crate::app::process::capabilities::visibility(&mut tx, agent_id).await?;
    let sql = format!(
        "{PRINCIPALS}, visible AS (
            SELECT r.id FROM public.process_runs r
            LEFT JOIN public.process_definitions d ON d.id=r.process_id
            {SHARE_CONFIG}

            WHERE r.id IN (SELECT child_run_id FROM public.process_node_attempts WHERE node_run_id=$1)
              AND r.deleted_at IS NULL
              AND ((d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL})
                   OR ($4 IS NOT NULL AND ($7::integer[] IS NULL OR r.launcher_agent_id=ANY($7))))
         )
         SELECT jsonb_build_object(
            'id',n.id,'node_key',n.node_key,'status',n.status,'output',n.output,
            'body_path',coalesce(n.context->'body_path','[]'::jsonb),
            'iteration',coalesce(n.context#>'{{loop,index}}',n.context->'foreach_index'),
            'attempts',coalesce((
                SELECT jsonb_agg(jsonb_build_object(
                    'id',a.id,'number',a.number,'status',a.status,'input',a.input,
                    'prompt',a.prompt,'error',a.error,'child_run_id',child.id,
                    'work_uri','galaris://work/'||a.work_id::text,
                    'receipt',CASE WHEN jsonb_typeof(a.receipt)='object' THEN
                        (CASE WHEN jsonb_typeof(a.receipt->'call')='string' AND a.receipt ? 'signature'
                              THEN a.receipt - ARRAY['arguments','signature','calls','deadline',
                                  'reply','rest_effect','rest_effect_retry_at']
                              ELSE a.receipt END) #- CASE
                                  WHEN jsonb_typeof(a.receipt->'authorization')='object'
                                  THEN ARRAY['authorization','continuation']
                                  ELSE ARRAY[]::text[] END
                        END
                ) ORDER BY a.number)
                FROM public.process_node_attempts a
                LEFT JOIN visible child ON child.id=a.child_run_id
                WHERE a.node_run_id=n.id
            ),'[]'::jsonb)
         ),n.started_at,n.finished_at
         FROM public.process_node_runs n WHERE n.id=$1 AND n.run_id=$6"
    );
    let (mut occurrence, started, finished): (Value, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(node)
            .bind(actor.user.id)
            .bind(global)
            .bind(agent_id)
            .bind(admin)
            .bind(run).bind(access.launchers)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Node occurrence not found"))?;
    super::decisions::restore_occurrence(&mut tx, run, node, &mut occurrence).await?;
    tx.commit().await?;
    for (field, date) in [("started_at", started), ("finished_at", finished)] {
        occurrence[field] = json!(date.map(|time| {
            let precision = if time.timestamp_subsec_micros() == 0 {
                SecondsFormat::Secs
            } else {
                SecondsFormat::Micros
            };
            time.to_rfc3339_opts(precision, false)
        }));
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(occurrence),
    ))
}
