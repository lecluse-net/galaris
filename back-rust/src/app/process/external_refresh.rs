//! Poll n8n without holding a database connection. Recheck both the caller
//! and the exact local execution version before applying an observation.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::{collections::BTreeMap, time::Duration};
use uuid::Uuid;

use super::{
    external_callback as callback,
    run_router::{LAUNCHER, RUN_FIELDS, summary},
};
use crate::{
    bridge::n8n,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        params,
        user::Actor,
    },
};

const MAX_FAILURES: &str = "PROCESS_REFRESH_MAX_FAILURES";
const STALENESS: &str = "PROCESS_REFRESH_STALENESS_SECONDS";
const TIMEOUT: &str = "PROCESS_REFRESH_TIMEOUT_SECONDS";
pub(super) const CONTROL: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/runs/{id}/refresh", post(refresh))
}

#[derive(sqlx::FromRow, PartialEq)]
pub(super) struct Current {
    pub(super) id: Uuid,
    pub(super) workflow_id: String,
    pub(super) engine_run_id: Option<String>,
    pub(super) callback_token: String,
    pub(super) correlation_id: String,
    pub(super) status: String,
    pub(super) engine_metadata: Value,
    pub(super) version: String,
    #[sqlx(skip)]
    pub(super) settings: BTreeMap<String, Option<String>>,
}

impl Current {
    pub(super) fn reference(&self) -> n8n::RunReference<'_> {
        n8n::RunReference {
            id: self.id,
            engine_run_id: self.engine_run_id.as_deref(),
            correlation_id: &self.correlation_id,
            callback_token: &self.callback_token,
        }
    }

    pub(super) fn engine(&self, state: &AppState) -> Option<n8n::Engine> {
        n8n::prepare_discovery(state.encryption.as_deref()?, &self.settings)
    }

    pub(super) fn waiting(&self) -> bool {
        self.status == "waiting"
            && matches!(
                self.engine_metadata["input_preparation"]["status"].as_str(),
                Some("collecting" | "ready")
            )
    }

    pub(super) fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "success" | "error" | "cancelled")
    }

    fn setting(&self, key: &str) -> Result<String, ApiError> {
        params::normalized_runtime_value(key, self.settings.get(key).and_then(Option::as_deref))
            .ok_or_else(ApiError::internal)
    }
}

pub(super) async fn load(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Current, ApiError> {
    actor.lock_grant(tx, headers, CONTROL).await?;
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    load_locked(tx, id, (!global).then_some(actor.user.id))
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    headers,
                    ["Run not found.", "Exécution introuvable.", "未找到运行。"],
                ),
            )
        })
}

/// The internal monitor selects candidates independently of a human session.
/// It must verify the locked version against the version selected for polling.
pub(super) async fn load_for_poll(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Current>, ApiError> {
    load_locked(db, id, None).await
}

async fn load_locked(
    db: &mut PgConnection,
    id: Uuid,
    owner: Option<i32>,
) -> Result<Option<Current>, ApiError> {
    let Some(mut run) = sqlx::query_as::<_, Current>(
        "SELECT r.id,r.engine_run_id,r.callback_token,r.correlation_id,r.status,r.engine_metadata,
                coalesce(nullif(r.launch_snapshot->>'workflow_id',''),d.engine_process_id) AS workflow_id,
                r.xmin::text AS version
         FROM public.process_runs r JOIN public.agents a ON a.id=r.launcher_agent_id
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='n8n'
           AND ($2::integer IS NULL OR (a.user_id=$2 AND a.deleted_at IS NULL))
         FOR UPDATE OF r FOR SHARE OF a,d",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(None);
    };
    let keys = [n8n::API_SETTINGS, &[MAX_FAILURES, STALENESS, TIMEOUT]].concat();
    run.settings = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT name,value FROM public.params WHERE name=ANY($1) ORDER BY name FOR SHARE",
    )
    .bind(keys)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    Ok(Some(run))
}

/// Only call while holding the authorized execution lock.
pub(super) async fn read(
    db: &mut PgConnection,
    id: Uuid,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut row: Value = sqlx::query_scalar(&format!(
        "SELECT to_jsonb(item) FROM (SELECT {RUN_FIELDS}
         FROM public.process_runs r LEFT JOIN public.process_definitions d ON d.id=r.process_id
         {LAUNCHER} WHERE r.id=$1) item"
    ))
    .bind(id)
    .fetch_one(db)
    .await?;
    row["summary"] = json!(summary(row["status"].as_str().unwrap_or_default(), headers));
    row["fresh"] = json!(true);
    Ok(Json(row))
}

pub(super) fn unavailable(code: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, code.to_owned())
}

/// Persist the result and Services receipt before attempting Work fan-in.
/// A leased child can be retried from the terminal run without another poll.
pub(super) async fn commit_then_resolve(
    tx: Transaction<'_, Postgres>,
    pool: &PgPool,
    id: Uuid,
    result: Json<Value>,
) -> Result<Json<Value>, ApiError> {
    tx.commit().await?;
    if result.0["await_work_id"].is_string()
        && matches!(
            result.0["status"].as_str(),
            Some("success" | "error" | "cancelled")
        )
    {
        let mut wait = pool.begin().await?;
        callback::resolve(&mut wait, id).await?;
        wait.commit().await?;
    }
    Ok(result)
}

async fn refresh(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let run = load(&mut tx, &actor, &headers, id).await?;
    if run.terminal() || run.waiting() || (run.status == "queued" && run.engine_run_id.is_none()) {
        let result = read(&mut tx, id, &headers).await?;
        return commit_then_resolve(tx, &state.pool, id, result).await;
    }
    tx.commit().await?;
    poll(state, actor, headers, run, None).await
}

/// n8n uses both integer and string identifiers. The execution ID alone
/// cannot authorize projecting a result into the selected workflow.
pub(super) fn matches_workflow(snapshot: &n8n::Snapshot, workflow: &str) -> bool {
    if workflow.is_empty() {
        return false;
    }
    match snapshot.raw.get("workflowId") {
        Some(Value::String(id)) => id == workflow,
        Some(Value::Number(id)) if id.is_i64() || id.is_u64() => id.to_string() == workflow,
        _ => false,
    }
}

pub(super) async fn observe(
    run: &Current,
    state: &AppState,
) -> Result<Result<n8n::Snapshot, (&'static str, bool)>, ApiError> {
    let timeout = run
        .setting(TIMEOUT)?
        .parse::<f64>()
        .ok()
        .and_then(|secs| Duration::try_from_secs_f64(secs).ok())
        .ok_or_else(ApiError::internal)?;
    let observed = if run.engine_run_id.as_deref().is_none_or(str::is_empty) {
        Ok(n8n::Snapshot::default())
    } else if let Some(engine) = run.engine(state) {
        match tokio::time::timeout(timeout, engine.get_run(&run.reference())).await {
            Ok(Ok(snapshot)) if !matches_workflow(&snapshot, &run.workflow_id) => {
                Err(("invalid_response", false))
            }
            Ok(result) => result.map_err(|error| (error.code, error.retryable)),
            Err(_) => Err(("engine_timeout", true)),
        }
    } else {
        Err(("invalid_configuration", false))
    };
    Ok(observed)
}

pub(super) async fn poll(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    run: Current,
    scope: Option<&super::external_sync::Scope>,
) -> Result<Json<Value>, ApiError> {
    let id = run.id;
    let observed = observe(&run, &state).await?;
    let mut tx = state.pool.begin().await?;
    let current = load(&mut tx, &actor, &headers, id).await?;
    if let Some(scope) = scope {
        scope.recheck(&mut tx, &actor, &headers, id).await?;
    }
    if run != current {
        // A callback, cancellation, concurrent refresh or settings change superseded this request.
        let result = read(&mut tx, id, &headers).await?;
        return commit_then_resolve(tx, &state.pool, id, result).await;
    }
    let failure = match observed {
        Ok(snapshot) => {
            if let Some(scope) = scope {
                scope.check_workflow(&snapshot, &headers)?;
            }
            apply(&mut tx, id, snapshot, "engine.refresh").await?;
            callback::reconcile(&mut tx, state.encryption.as_deref(), id).await?;
            None
        }
        Err((code, retryable)) => {
            failed(&mut tx, &current, code, retryable).await?;
            Some(code)
        }
    };
    let result = read(&mut tx, id, &headers).await?;
    callback::notify(
        &mut tx,
        id,
        result.0["status"].as_str().ok_or_else(ApiError::internal)?,
    )
    .await?;
    let result = commit_then_resolve(tx, &state.pool, id, result).await?;
    if let Some(code) = failure {
        super::metrics::refresh_failure(n8n::SERVICE_CODE, code);
        return Err(unavailable(code));
    }
    Ok(result)
}

pub(super) async fn apply(
    db: &mut PgConnection,
    id: Uuid,
    snapshot: n8n::Snapshot,
    event_type: &str,
) -> Result<(), ApiError> {
    let limit = callback::limit(db).await?;
    let status = serde_json::to_value(snapshot.status).map_err(|_| ApiError::internal())?;
    let target = status.as_str().ok_or_else(ApiError::internal)?;
    let error = snapshot.error.map(|err| {
        json!({
            "code":err.code.chars().take(100).collect::<String>(),
            "message":err.message,"node_name":err.node_name
        })
    });
    let payload = json!({"status":target,"engine_run_id":snapshot.engine_run_id,"output":snapshot.output,"error":error,"raw":snapshot.raw});
    if !callback::transition(db, id, target, event_type, "galaris", payload).await? {
        return Ok(());
    }
    let output = snapshot
        .output
        .map(|value| callback::clean(Value::Object(value), limit))
        .transpose()?;
    let raw = callback::clean(Value::Object(snapshot.raw), limit)?;
    let error = error.unwrap_or(Value::Null);
    let message = callback::clean(error["message"].clone(), limit)?;
    let mut metadata = json!({"last_observed_at":Utc::now(),"refresh_failures":0,"last_refresh_error":null,
        "next_refresh_at":null,"observation_degraded":false});
    if error["node_name"].is_string() {
        metadata["failed_node"] = error["node_name"].clone();
    }
    sqlx::query(
        "UPDATE public.process_runs SET engine_run_id=coalesce($2,engine_run_id),
         output=coalesce($3,output),raw_snapshot=$4,engine_metadata=engine_metadata||$5,
         error_code=coalesce($6,CASE WHEN error_code<>'observation_unavailable' THEN error_code END),
         error_message=coalesce($7,CASE WHEN error_code IS DISTINCT FROM 'observation_unavailable' THEN error_message END),
         updated_at=clock_timestamp() WHERE id=$1"
    ).bind(id).bind(snapshot.engine_run_id).bind(output).bind(raw).bind(metadata)
        .bind(error["code"].as_str()).bind(message.as_str()).execute(db).await?;
    Ok(())
}

pub(super) async fn failed(
    db: &mut PgConnection,
    run: &Current,
    code: &str,
    retryable: bool,
) -> Result<(), ApiError> {
    let previous = &run.engine_metadata["refresh_failures"];
    let failures = previous
        .as_u64()
        .or_else(|| previous.as_str()?.parse().ok())
        .unwrap_or_default()
        .saturating_add(1);
    let max: u64 = run
        .setting(MAX_FAILURES)?
        .parse()
        .map_err(|_| ApiError::internal())?;
    let stale: u64 = run
        .setting(STALENESS)?
        .parse()
        .map_err(|_| ApiError::internal())?;
    let delay = stale
        .clamp(1, 3600)
        .saturating_mul(1 << (failures - 1).min(10))
        .min(3600);
    let degraded = failures >= max || !retryable;
    let now = Utc::now();
    let metadata = json!({"refresh_failures":failures,"last_refresh_error":code,"last_refresh_error_code":code,
        "last_refresh_failed_at":now,"next_refresh_at":now+chrono::Duration::seconds(delay as i64),"observation_degraded":degraded});
    sqlx::query(
        "UPDATE public.process_runs SET engine_metadata=engine_metadata||$2,
         error_code=CASE WHEN $3 THEN 'observation_unavailable' ELSE error_code END,
         error_message=CASE WHEN $3 THEN $4 ELSE error_message END,
         updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(run.id)
    .bind(metadata)
    .bind(degraded)
    .bind(code)
    .execute(&mut *db)
    .await?;
    callback::append(
        db,
        run.id,
        "engine.refresh.failed",
        "galaris",
        None,
        json!({"code":code,"attempt":failures,"retryable":retryable}),
    )
    .await?;
    if degraded && matches!(run.status.as_str(), "running" | "waiting") {
        callback::transition(
            db,
            run.id,
            "unknown",
            "engine.observation.degraded",
            "galaris",
            json!({"code":code,"refresh_failures":failures}),
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
