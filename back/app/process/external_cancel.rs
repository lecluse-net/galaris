//! Best-effort n8n cancellation. Commit the intent before contacting n8n, so a
//! callback can finish the run even while the stop request is in flight.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use super::{
    external_callback::{notify, reconcile, transition},
    external_refresh::{Current, apply, commit_then_resolve, load, matches_workflow, read, unavailable},
    metrics,
};
use crate::{
    app::process::capabilities::external as n8n,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

#[cfg(all(test, galaris_server))]
#[path = "tests/external_cancel/mod.rs"]
mod tests;
#[cfg(all(test, galaris_server))]
pub(super) use tests::{mock, verify, verify_lease, verify_permit};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/runs/{id}/cancel", post(cancel))
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Cancellation {
        state: &state,
        actor: &actor,
        headers: &headers,
        id,
    }
    .request()
    .await
    .map(Json)
}

struct Cancellation<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    headers: &'a HeaderMap,
    id: Uuid,
}

impl Cancellation<'_> {
    async fn request(&self) -> Result<Value, ApiError> {
        let id = self.id;
        let mut tx = self.state.pool.begin().await?;
        let run = load(&mut tx, self.actor, self.headers, id).await?;
        if run.terminal() {
            return self.finish(tx, Outcome::Unchanged).await;
        }
        if run.waiting() {
            transition(
                &mut tx,
                id,
                "cancelled",
                "run.inputs.cancelled",
                "galaris",
                json!({}),
            )
            .await?;
            return self.finish(tx, Outcome::Confirmed).await;
        }
        metrics::cancel_request(n8n::SERVICE_CODE);
        if run.status == "queued" && cancel_pending_job(&mut tx, id).await? {
            local_cancellation(&mut tx, id, false).await?;
            return self.finish(tx, Outcome::Confirmed).await;
        }
        let remote = run
            .engine_run_id
            .as_deref()
            .is_some_and(|id| !id.is_empty());
        let dispatch = if remote && let Some(engine) = run.engine(self.state).await {
            let deadline = Instant::now()
                .checked_add(engine.timeout)
                .ok_or_else(|| unavailable("invalid_configuration"))?;
            if !claim_stop(&mut tx, id, engine.timeout.as_secs_f64()).await? {
                return self.finish(tx, Outcome::Unchanged).await;
            }
            Some((engine, deadline))
        } else {
            None
        };
        transition(
            &mut tx,
            id,
            "cancelling",
            "engine.cancel.requested",
            "galaris",
            json!({}),
        )
        .await?;
        if !remote {
            local_cancellation(&mut tx, id, true).await?;
            return self.finish(tx, Outcome::LocalOnly).await;
        }
        // The intent itself changes status and engine metadata. Compare against
        // this new state, including the configured provider and remote identity.
        let pending = load(&mut tx, self.actor, self.headers, id).await?;
        if pending.status != run.status {
            notify(&mut tx, id, &pending.status).await?;
        }
        tx.commit().await?;
        let Some((engine, deadline)) = dispatch else {
            return Err(unavailable("invalid_configuration"));
        };
        self.stop(pending, engine, deadline).await
    }

    async fn stop(
        &self,
        pending: Current,
        engine: n8n::Engine,
        deadline: Instant,
    ) -> Result<Value, ApiError> {
        let id = self.id;
        // A first callback may have supplied the polling key. Check its workflow
        // before sending a stop, then recheck the caller and lease after the GET.
        let remote_id = pending
            .engine_run_id
            .as_deref()
            .ok_or_else(ApiError::internal)?;
        let verified = timeout_at(
            deadline,
            engine.correlated_status(&pending.workflow_id, remote_id),
        )
        .await
        .map_err(|_| "engine_timeout")
        .and_then(|response| response.map_err(|error| error.code));
        let result = match verified {
            Err(code) => Err(code),
            Ok(status) => {
                let mut tx = self.state.pool.begin().await?;
                if load(&mut tx, self.actor, self.headers, id).await? != pending {
                    return self.finish(tx, Outcome::Unchanged).await;
                }
                tx.commit().await?;
                let terminal = matches!(
                    status,
                    n8n::RunStatus::Success | n8n::RunStatus::Error | n8n::RunStatus::Cancelled
                );
                if Instant::now() >= deadline {
                    Err("engine_timeout")
                } else {
                    // A completed execution needs its full result, never a stop.
                    let reference = pending.reference();
                    let observed = if terminal {
                        timeout_at(deadline, engine.get_run(&reference)).await
                    } else {
                        timeout_at(deadline, engine.cancel_run(&reference)).await
                    };
                    observed
                        .map_err(|_| "engine_timeout")
                        .and_then(|response| response.map_err(|error| error.code))
                        .and_then(|snapshot| {
                            if terminal && snapshot.status != status {
                                return Err("invalid_response");
                            }
                            if (terminal || snapshot.raw.contains_key("workflowId"))
                                && !matches_workflow(&snapshot, &pending.workflow_id)
                            {
                                return Err("invalid_response");
                            }
                            Ok(snapshot)
                        })
                }
            }
        };
        self.receipt(pending, result).await
    }

    async fn receipt(
        &self,
        pending: Current,
        result: Result<n8n::Snapshot, &'static str>,
    ) -> Result<Value, ApiError> {
        let id = self.id;
        let mut tx = self.state.pool.begin().await?;
        let current = load(&mut tx, self.actor, self.headers, id).await?;
        if current != pending {
            return self.finish(tx, Outcome::Unchanged).await;
        }
        // The row version still matches our claim. Release it before applying a
        // terminal snapshot, or immediately on a transport failure to allow retry.
        sqlx::query("UPDATE public.process_runs SET execution_state=execution_state-'n8n_cancel_until' WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        let outcome = match result {
            Ok(snapshot) => {
                apply(&mut tx, id, snapshot, "engine.cancel.confirmed").await?;
                remote_flag(&mut tx, id, false).await?;
                Outcome::Confirmed
            }
            Err("cancel_unsupported") => {
                local_cancellation(&mut tx, id, true).await?;
                Outcome::LocalOnly
            }
            Err(code) => {
                tx.commit().await?;
                return Err(unavailable(code));
            }
        };
        self.finish(tx, outcome).await
    }

    async fn finish(
        &self,
        mut tx: Transaction<'_, Postgres>,
        outcome: Outcome,
    ) -> Result<Value, ApiError> {
        let id = self.id;
        if outcome == Outcome::Confirmed {
            reconcile(&mut tx, self.state.encryption.as_deref(), id).await?;
        }
        let result = read(&mut tx, id, self.headers).await?;
        if outcome != Outcome::Unchanged {
            notify(
                &mut tx,
                id,
                result["status"].as_str().ok_or_else(ApiError::internal)?,
            )
            .await?;
        }
        commit_then_resolve(tx, &self.state.pool, id, result).await
    }
}

// A row lock serializes admission across workers, not the network call. The
// private lease outlives the HTTP deadline by a small margin to let the owner
// reacquire the row. Interrupted calls are retryable once the lease expires.
async fn claim_stop(db: &mut PgConnection, id: Uuid, seconds: f64) -> Result<bool, ApiError> {
    let claim = sqlx::query(
        "UPDATE public.process_runs
         SET execution_state=execution_state || jsonb_build_object(
             'n8n_cancel_until',extract(epoch FROM clock_timestamp()) + $2::float8 + 5)
         WHERE id=$1 AND CASE WHEN jsonb_typeof(execution_state->'n8n_cancel_until')='number'
             THEN (execution_state->>'n8n_cancel_until')::numeric <= extract(epoch FROM clock_timestamp())
             ELSE true END",
    ).bind(id).bind(seconds).execute(db).await?;
    Ok(claim.rows_affected() == 1)
}

async fn cancel_pending_job(db: &mut PgConnection, id: Uuid) -> Result<bool, ApiError> {
    let updated = sqlx::query(
        "UPDATE public.process_start_jobs SET status='cancelled'
         WHERE id=(SELECT id FROM public.process_start_jobs
                   WHERE run_id=$1 AND status='pending' AND locked_at IS NULL
                   FOR UPDATE SKIP LOCKED)",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(updated.rows_affected() == 1)
}

async fn local_cancellation(
    db: &mut PgConnection,
    id: Uuid,
    may_continue: bool,
) -> Result<(), ApiError> {
    if transition(
        db,
        id,
        "cancelled",
        "run.cancelled",
        "galaris",
        json!({"remote_may_continue": may_continue}),
    )
    .await?
        && may_continue
    {
        remote_flag(db, id, true).await?;
    }
    Ok(())
}

async fn remote_flag(db: &mut PgConnection, id: Uuid, may_continue: bool) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE public.process_runs
         SET engine_metadata=engine_metadata || jsonb_build_object('remote_may_continue',$2::boolean),
             updated_at=clock_timestamp() WHERE id=$1",
    ).bind(id).bind(may_continue).execute(db).await?;
    Ok(())
}

#[derive(PartialEq, Eq)]
enum Outcome {
    Unchanged,
    Confirmed,
    // The local run is terminal, but dispatch may still be in flight.
    LocalOnly,
}
