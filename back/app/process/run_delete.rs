//! Administrative removal of an isolated terminal run. The database owns
//! dependent records; Storage owns alias retirement and later byte reclamation.
use std::path::PathBuf;

use axum::{
    Extension, Router,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode},
    routing::delete,
};
use serde_json::json;
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    storage,
    user::Actor,
    websocket,
};

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes() -> Router<AppState> {
    with_root(storage::configured_file_root())
}

fn with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route("/api/processes/runs/{id}", delete(remove))
        .layer(Extension(Root(root)))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(Root(root)): Extension<Root>,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path(id) = path.map_err(|_| {
        ApiError::path_validation("run_id", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let mut tx = state.pool.begin().await?;
    let (global, _) = super::run_access::Grants::pin(
        &mut tx, &actor, &headers, &["PROCESS_ADMIN"],
    )
    .await?
    .management();
    remove_terminal(&mut tx, id, actor.user.id, global, &headers, root).await?;
    crate::core::events::Fact::ProcessRunDeleted.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

async fn remove_terminal(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    global: bool,
    headers: &HeaderMap,
    root: Option<PathBuf>,
) -> Result<(), ApiError> {
    // PROCESS_ADMIN controls every live native definition. External runs
    // still require management of the launcher in the caller's active role.
    let (launcher, native, terminal, nested): (i32, bool, bool, bool) = sqlx::query_as(
        "SELECT r.launcher_agent_id,r.engine_code='galaris',
                r.status IN ('success','error','cancelled'), r.parent_run_id IS NOT NULL
         FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id
         JOIN public.agents a ON a.id=r.launcher_agent_id
         WHERE r.id=$1 AND r.deleted_at IS NULL
           AND CASE WHEN r.engine_code='galaris' THEN d.deleted_at IS NULL AND d.code IS NOT NULL
                    ELSE $2 OR (a.user_id=$3 AND a.deleted_at IS NULL) END
         FOR UPDATE OF r FOR SHARE OF d,a",
    )
    .bind(id)
    .bind(global)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Run not found.", "Exécution introuvable.", "未找到运行。"],
            ),
        )
    })?;
    if !terminal {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "An active run must finish or be cancelled before deletion.",
                    "Une exécution active doit se terminer ou être annulée avant sa suppression.",
                    "活动中的运行必须先结束或取消才能删除。",
                ],
            ),
        ));
    }
    // A child inserted before the parent lock may have just committed.
    // Recheck using a fresh snapshot after acquiring the FK exclusion lock.
    if nested || !isolated(tx, id, false).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "A run referenced by process ancestry must retain its durable history",
        ));
    }
    if native {
        #[cfg(target_os = "linux")]
        storage::retire_file_references(
            tx,
            &root.ok_or_else(ApiError::internal)?,
            &format!("galaris://processes/runs/{id}/attachments/"),
            Some(user),
        )
        .await
        .map_err(|error| match error {
            storage::PurgeError::Database(cause) => ApiError::from(cause),
            _ => ApiError::internal(),
        })?;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = root;
            return Err(ApiError::internal());
        }
    }
    erase(tx, id, launcher).await.map_err(|error| {
        if error.as_database_error().is_some_and(|e| e.is_foreign_key_violation()) {
            ApiError::new(StatusCode::CONFLICT, "The run is still referenced")
        } else {
            ApiError::from(error)
        }
    })
}

/// Call only after locking the target. Delegated erasure additionally
/// requires any outstanding start job to have reached a terminal state.
pub(super) async fn isolated(
    tx: &mut Tx<'_>,
    id: Uuid,
    require_final_job: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE parent_run_id=$1 OR root_run_id=$1)
           AND (NOT $2 OR NOT EXISTS(SELECT FROM public.process_start_jobs
                WHERE run_id=$1 AND status NOT IN ('done','cancelled','failed')))",
    )
    .bind(id)
    .bind(require_final_job)
    .fetch_one(&mut **tx)
    .await
}

/// HTTP and MCP apply their respective authority and storage policy before
/// releasing the exact locked run and its notification together.
pub(super) async fn erase(
    tx: &mut Tx<'_>,
    id: Uuid,
    launcher: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 RETURNING id")
        .bind(id)
        .bind(launcher)
        .fetch_one(&mut **tx)
        .await?;
    websocket::notify(
        tx,
        "process_run.delete",
        None,
        json!({"id":id,"launcher_agent_id":launcher}),
    )
    .await
}

#[cfg(test)]
include!("tests/run_delete/cases.rs");
