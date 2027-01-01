//! External providers authenticate with a capability scoped to a single run.
//! Serialize the journal and projections on that run, including rejected events.
use crate::app::process::persistence::external_callback as statements;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    routing::post,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::{metrics, realtime};
use crate::{
    app::process::capabilities::{unavailable, work::{ProcessResult, RESOLVE}},
    core::{
        http::{ApiError, AppState, localized},
        params,
    },
};

mod receipt;
mod sanitize;
#[cfg(all(test, galaris_server))]
#[path = "tests/external_callback/mod.rs"]
pub(super) mod tests;
pub(super) use receipt::reconcile;
pub(super) use sanitize::{clean, limit};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/runs/{id}/events", post(receive))
}


pub(super) async fn authenticated(
    db: &mut PgConnection,
    headers: &HeaderMap,
    expected: &str,
) -> Result<bool, ApiError> {
    let header = crate::app::process::capabilities::external::keys().await?.callback_header;
    let stored = params::stored_value_in(db, header).await?;
    matches_token(header, headers, expected, stored.as_deref())
}

fn matches_token(
    header: &str,
    headers: &HeaderMap,
    expected: &str,
    stored: Option<&str>,
) -> Result<bool, ApiError> {
    let header_name =
        params::normalized_runtime_value(header, stored).ok_or_else(ApiError::internal)?;
    let candidate = match headers.get(&header_name) {
        Some(value) if !value.is_empty() => value.as_bytes(),
        _ => headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or_default()
            .trim()
            .as_bytes(),
    };
    Ok(!expected.is_empty() && bool::from(expected.as_bytes().ct_eq(candidate)))
}

#[derive(Deserialize, Serialize)]
struct EngineError {
    code: String,
    message: String,
    node_name: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Callback {
    event_id: String,
    status: String,
    engine_run_id: Option<String>,
    node_name: Option<String>,
    event_type: Option<String>,
    error: Option<EngineError>,
    output: Option<serde_json::Map<String, Value>>,
    occurred_at: Option<Value>,
}

fn terminal(status: &str) -> bool {
    matches!(status, "success" | "error" | "cancelled")
}

fn execution_conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Conflicting process execution identity",
    )
}

fn occurred(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(text) = value.as_str() {
        if let Ok(date) = DateTime::parse_from_rfc3339(text) {
            return Some(date.to_utc());
        }
        for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
            if let Ok(date) = NaiveDateTime::parse_from_str(text, fmt) {
                return Some(date.and_utc());
            }
        }
        if let Ok(date) = text.parse::<NaiveDate>() {
            return Some(date.and_hms_opt(0, 0, 0)?.and_utc());
        }
    }
    let raw = value.as_f64().or_else(|| value.as_str()?.parse().ok())?;
    if !raw.is_finite() {
        return None;
    }
    let seconds = if raw.abs() > 20_000_000_000.0 {
        raw / 1000.0
    } else {
        raw
    };
    DateTime::from_timestamp_micros((seconds * 1_000_000.0).round() as i64)
}

async fn receive(
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
    headers: HeaderMap,
    Json(event): Json<Callback>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process callback");
    if !(1..=255).contains(&event.event_id.chars().count())
        || !matches!(
            event.status.as_str(),
            "running" | "waiting" | "success" | "error" | "cancelled"
        )
        || event
            .engine_run_id
            .as_ref()
            .is_some_and(|id| id.chars().count() > 255)
        || event
            .event_type
            .as_ref()
            .is_some_and(|kind| kind.chars().count() > 100)
        || event
            .error
            .as_ref()
            .is_some_and(|err| err.code.chars().count() > 100)
    {
        return Err(invalid());
    }
    let when = event
        .occurred_at
        .as_ref()
        .map(|value| occurred(value).ok_or_else(invalid))
        .transpose()?;
    let mut tx = state.pool.begin().await?;
    let Recorded { engine, status, duplicate, pending } = event
        .record(&mut tx, run, &headers, when, state.encryption.as_deref())
        .await?;
    tx.commit().await?;
    if duplicate {
        metrics::callback_duplicate(&engine);
    } else {
        metrics::callback(&engine, &event.status, when);
    }
    // A Work failure must not undo the provider's final result. Redelivery
    // retries just the unresolved wait, without inserting a second event.
    if pending && terminal(&status) {
        let mut tx = state.pool.begin().await?;
        resolve(&mut tx, run).await?;
        tx.commit().await?;
    }
    Ok(Json(
        json!({"ok":true,"duplicate":duplicate,"run_id":run,"status":status}),
    ))
}

struct Recorded {
    engine: String,
    status: String,
    duplicate: bool,
    pending: bool,
}

#[derive(sqlx::FromRow)]
struct LockedRun {
    engine: String,
    token: String,
    remote: Option<String>,
    pending: bool,
    permit: bool,
    #[sqlx(flatten)]
    state: RunState,
}

impl Callback {
    async fn record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        run: Uuid,
        headers: &HeaderMap,
        when: Option<DateTime<Utc>>,
        encryption: Option<&crate::core::crypto::Encryption>,
    ) -> Result<Recorded, ApiError> {
        let LockedRun { engine, token, remote, pending, permit, state } = sqlx::query_as(
            statements::RECORD_SELECT_RUNS,
        )
        .bind(run)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(headers, ["Run not found.", "Exécution introuvable.", "未找到运行。"]),
            )
        })?;
        let header = crate::app::process::capabilities::external::keys().await?.callback_header;
        let settings = params::stored_values_in(&mut **tx, &[header, sanitize::NAME]).await?;
        let setting = |name: &str| settings.get(name).and_then(Option::as_deref);
        if !matches_token(header, headers, &token, setting(header))? {
            metrics::callback_auth_failure(&engine);
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                localized(headers, [
                    "Invalid callback token.",
                    "Jeton de callback invalide.",
                    "回调令牌无效。",
                ]),
            ));
        }
        if engine == "galaris" {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Internal runs accept only fenced engine transitions",
            ));
        }
        // A separate statement observes a concurrent delivery that committed
        // while this transaction was waiting on the run lock.
        let duplicate: bool = sqlx::query_scalar(
            statements::RECORD_SELECT_RUN_EVENTS,
        )
        .bind(run)
        .bind(&self.event_id)
        .fetch_one(&mut **tx)
        .await?;
        if duplicate {
            return Ok(Recorded { engine, status: state.status, duplicate, pending });
        }

        // A first observation can recover a lost launch receipt. A later
        // callback cannot redirect polling or cancellation to a different run.
        if !terminal(&state.status)
            && let Some(bound) = remote.as_deref().filter(|id| !id.is_empty())
            && self.engine_run_id.as_deref().is_some_and(|id| !id.is_empty() && id != bound)
        {
            return Err(execution_conflict());
        }

        let bytes = sanitize::parse_limit(setting(sanitize::NAME))?;
        let mut payload = json!(self);
        if let Some(time) = when {
            payload["occurred_at"] = json!(time);
        }
        let observation = clean(payload.clone(), bytes)?;
        let kind = self.event_type.as_deref().filter(|s| !s.is_empty())
            .unwrap_or("engine.callback.received");
        let change = if terminal(&self.status) { "run.completed" } else { "run.progress" };
        let accepted = state.annotate(&self.status, &mut payload);
        sqlx::query(
            statements::RECORD_INSERT_RUN_EVENTS,
        )
        .bind(run)
        .bind(&engine)
        .bind(kind)
        .bind(&self.event_id)
        .bind(observation)
        .bind(change)
        .bind(clean(payload, bytes)?)
        .execute(&mut **tx)
        .await?;
        let status = if accepted {
            state.advance(tx, run, &self.status).await?;
            project(tx, run, self, state.status == "unknown", bytes).await?;
            if permit && terminal(&self.status) {
                reconcile(tx, encryption, run).await?;
            }
            self.status.clone()
        } else {
            state.status
        };
        notify(tx, run, &status).await?;
        Ok(Recorded { engine, status, duplicate, pending })
    }
}

async fn project(
    db: &mut PgConnection,
    run: Uuid,
    event: &Callback,
    recovered: bool,
    bytes: usize,
) -> Result<(), ApiError> {
    let output = event
        .output
        .as_ref()
        .map(|v| clean(json!(v), bytes))
        .transpose()?;
    let code = event.error.as_ref().map(|err| err.code.as_str());
    let message = event
        .error
        .as_ref()
        .map(|err| clean(json!(err.message), bytes))
        .transpose()?;
    sqlx::query(
        statements::PROJECT_UPDATE_RUNS,
    )
    .bind(run)
    .bind(&event.engine_run_id)
    .bind(output)
    .bind(code)
    .bind(message.as_ref().and_then(Value::as_str))
    .bind(recovered)
    .execute(db)
    .await
    .map_err(|error| {
        if error.as_database_error().and_then(|db| db.constraint()) == Some("uq_process_runs_engine_execution") {
            execution_conflict()
        } else {
            error.into()
        }
    })?;
    Ok(())
}

pub(super) async fn append(
    db: &mut PgConnection,
    run: Uuid,
    kind: &str,
    source: &str,
    event_id: Option<&str>,
    payload: Value,
) -> Result<(), ApiError> {
    let payload = clean(payload, limit(db).await?)?;
    sqlx::query(
        statements::APPEND_INSERT_RUN_EVENTS,
    )
    .bind(run)
    .bind(source)
    .bind(kind)
    .bind(event_id)
    .bind(payload)
    .execute(db)
    .await?;
    Ok(())
}

fn accepts(current: &str, target: &str) -> bool {
    if terminal(current) {
        return false;
    }
    if current == target {
        return true;
    }
    match current {
        "queued" => matches!(target, "running" | "waiting" | "unknown") || terminal(target),
        "running" | "waiting" | "unknown" => {
            matches!(target, "running" | "waiting" | "cancelling" | "unknown") || terminal(target)
        }
        "cancelling" => terminal(target),
        _ => false,
    }
}

pub(super) async fn transition(
    db: &mut PgConnection,
    run: Uuid,
    target: &str,
    kind: &str,
    source: &str,
    mut payload: Value,
) -> Result<bool, ApiError> {
    let state: RunState = sqlx::query_as(
        statements::TRANSITION_SELECT_RUNS,
    )
    .bind(run)
    .fetch_one(&mut *db)
    .await?;
    let accepted = state.annotate(target, &mut payload);
    append(db, run, kind, source, None, payload).await?;
    if accepted {
        state.advance(db, run, target).await?;
    }
    Ok(accepted)
}

/// Current at the owning run lock, reused by dispatch, cancellation, polling
/// and callbacks. The observation journal also records rejected transitions.
#[derive(sqlx::FromRow)]
struct RunState {
    status: String,
    started_at: Option<DateTime<Utc>>,
    code: String,
}

impl RunState {
    fn annotate(&self, target: &str, payload: &mut Value) -> bool {
        let accepted = accepts(&self.status, target);
        payload["from"] = json!(self.status);
        payload["to"] = json!(target);
        payload["accepted"] = json!(accepted);
        accepted
    }

    async fn advance(
        &self,
        db: &mut PgConnection,
        run: Uuid,
        target: &str,
    ) -> Result<(), sqlx::Error> {
        if self.status == target {
            return Ok(());
        }
        let now = Utc::now();
        sqlx::query(
            statements::ADVANCE_UPDATE_RUNS,
        )
        .bind(run)
        .bind(target)
        .bind(now)
        .bind(now.to_rfc3339())
        .bind(terminal(target))
        .execute(db)
        .await?;
        if terminal(target) && let Some(start) = self.started_at {
            metrics::run_duration(&self.code, (now - start).as_seconds_f64());
        }
        Ok(())
    }
}

pub(super) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<(), sqlx::Error> {
    let row=sqlx::query_as::<_,(Uuid,String,String,Option<Value>,Option<String>)>(
        statements::RESOLVE_SELECT_RUNS
    ).bind(run).fetch_optional(&mut **tx).await?;
    if let Some((child, label, status, output, error)) = row {
        let result = ProcessResult { run, child, label, status, output, error };
        RESOLVE.emit((&mut *tx, result)).await.map_err(unavailable)??;
        sqlx::query(statements::RESOLVE_UPDATE_RUNS)
        .bind(run).execute(&mut **tx).await?;
    }
    Ok(())
}

pub(super) async fn notify(db: &mut PgConnection, run: Uuid, status: &str) -> Result<(), ApiError> {
    let state: realtime::Status =
        serde_json::from_value(json!(status)).map_err(|_| ApiError::internal())?;
    realtime::updated(db, run, state).await?;
    Ok(())
}
