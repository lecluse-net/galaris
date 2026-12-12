//! Autonomous server only. During coexistence Python owns this periodic job.

use super::*;
use crate::app::code::lock_editor_runtime;
use std::time::Duration;
use tokio::time::{self, MissedTickBehavior};

pub(crate) async fn serve(state: AppState) {
    let mut tick = time::interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tick.tick() => (),
        }
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            result = time::timeout(Duration::from_secs(90), reconcile(&state)) => {
                match result {
                    Ok(Ok(())) => (),
                    Ok(Err(error)) => tracing::warn!(status = %error.status(), "Editor reconciliation interrupted"),
                    Err(_) => tracing::warn!("Editor reconciliation batch timed out"),
                }
            },
        }
    }
}

async fn reconcile(state: &AppState) -> Result<(), ApiError> {
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.code_sessions WHERE state IN ('opening','ready','closing','failed')
         ORDER BY reconciled_at NULLS FIRST,created_at,id LIMIT 128",
    ).fetch_all(&state.pool).await?;
    for id in sessions {
        match transition(state, id).await {
            Ok(Some(connection)) => {
                let stopped = time::timeout(Duration::from_secs(5), close(state, id, connection)).await;
                if !matches!(stopped, Ok(Ok(()))) {
                    tracing::warn!(session=%id, "Editor cleanup pending");
                }
            }
            Ok(None) => (),
            Err(error) => tracing::warn!(session=%id, status=%error.status(), "Editor lease check failed"),
        }
    }
    Ok(())
}

pub(in crate::app::code) async fn transition(state: &AppState, id: Uuid) -> Result<Option<i32>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(connection) = sqlx::query_scalar::<_, i32>(
        "SELECT w.connection_id FROM public.code_sessions s
         JOIN public.code_workspaces w ON w.id=s.workspace_id
         WHERE s.id=$1 AND s.state IN ('opening','ready','closing','failed')
         FOR UPDATE OF s SKIP LOCKED",
    ).bind(id).fetch_optional(&mut *tx).await? else { return Ok(None) };
    sqlx::query("UPDATE public.code_sessions SET reconciled_at=clock_timestamp() WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    let authorized = async {
        let row = lease(&mut tx, id, false, true).await?;
        row.connection(state, &mut tx).await
    }.await;
    match authorized {
        Ok(_) => {
            tx.commit().await?;
            Ok(None)
        }
        Err(error) if error.status() == StatusCode::FORBIDDEN => {
            // Persist revocation before stopping the process. A cancelled
            // transport leaves a retryable closing record, never a live cookie.
            sqlx::query("UPDATE public.code_sessions SET state='closing',cookie_digest=NULL,
                         ticket_digest=NULL,ticket_expires_at=NULL WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(Some(connection))
        }
        Err(error) => {
            tx.commit().await?;
            Err(error)
        }
    }
}

async fn close(state: &AppState, id: Uuid, connection: i32) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_editor_runtime(&mut tx, connection).await?;
    let row: Option<(i32, String, String, sqlx::types::Json<Vec<String>>, String, String)> =
        sqlx::query_as(
            "SELECT w.agent_id,w.home,w.root,w.git_paths,w.generation,w.connection_fingerprint
             FROM public.code_sessions s JOIN public.code_workspaces w ON w.id=s.workspace_id
             WHERE s.id=$1 AND s.state='closing' AND w.connection_id=$2 FOR UPDATE OF s",
        ).bind(id).bind(connection).fetch_optional(&mut *tx).await?;
    let Some((agent, home, root, paths, generation, connection_fingerprint)) = row else { return Ok(()) };
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let console = BoundConsole::resolve(&mut tx, connection, agent, key).await.map_err(|_| denied())?;
    if !console.matches(&CheckoutObservation {
        home, root, git_paths: paths.0, generation, connection_fingerprint,
    }) {
        return Err(denied());
    }
    match console.editor(&mut tx, state, id, "stop", json!(false)).await {
        Ok(()) | Err("gone") => (),
        Err(reason) => return Err(offline(reason)),
    }
    sqlx::query("UPDATE public.code_sessions SET state='closed' WHERE id=$1 AND state='closing'")
        .bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
