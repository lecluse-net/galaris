//! HTTP delivery to pending waits owned by the native Rust worker.
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    bpmn_linear_compiler::accepts_event_payload,
    scheduled_control::{CONTROL, Run, locked_run},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) mod waits;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/runs/{id}/events", post(signal))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

#[derive(Deserialize)]
pub(super) struct Signal {
    event_id: Uuid,
    name: Option<String>,
    correlation: Option<String>,
    message_ref: Option<Value>,
    signal_ref: Option<Value>,
    completion_activity: Option<Uuid>,
    payload: Option<Value>,
}

pub(super) fn identifier(text: &str, message: bool) -> bool {
    text
            .as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphabetic() || (message && *c == b'_'))
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

impl Signal {
    pub(super) fn canonical(self) -> Result<Value, ApiError> {
        if self.completion_activity.is_some() {
            return Err(invalid(
                "Default multi-instance Signals are emitted by the activity",
            ));
        }
        if self.signal_ref.is_some() {
            return Err(invalid("Qualified Signals are broadcast by process events"));
        }
        let mut event = json!({"event_id":self.event_id});
        if let Some(raw) = self.correlation {
            let correlation = raw.trim();
            if correlation.is_empty()
                || correlation.contains('\0')
            {
                return Err(invalid("Invalid event correlation"));
            }
            event["correlation"] = json!(correlation);
        }
        if let Some(reference) = self.message_ref {
            if self.name.is_some() {
                return Err(invalid(
                    "Select either a signal name or a process message reference",
                ));
            }
            if !reference.as_object().is_some_and(|o| o.len() == 2)
                || !reference["namespace"].as_str().is_some_and(|ns| {
                    !ns.is_empty() && !ns.contains('\0')
                })
                || !reference["id"]
                    .as_str()
                    .is_some_and(|id| identifier(id, true))
            {
                return Err(invalid("Invalid process message reference"));
            }
            event["message_ref"] = reference;
            if let Some(payload) = self.payload {
                if !accepts_event_payload(&payload) {
                    return Err(invalid("Invalid or unsupported typed Message payload"));
                }
                event["payload"] = payload;
            }
        } else {
            if self.payload.is_some()
                || event["correlation"].is_null()
                || !self
                    .name
                    .as_deref()
                    .is_some_and(|name| identifier(name, false))
            {
                return Err(invalid("A named signal requires a name and correlation"));
            }
            event["name"] = json!(self.name);
        }
        Ok(event)
    }
}

async fn signal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    input: Result<Json<Signal>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, CONTROL).await?;
    let Json(command) = input.map_err(|_| invalid("Invalid process event"))?;
    let key = format!("signal:{}", command.event_id);
    let event = command.canonical()?;
    let mut tx = state.pool.begin().await?;
    let run = locked_run(&mut tx, &actor, id, false).await?;
    let receipt = accept(&mut tx, id, run, &key, event).await?;
    tx.commit().await?;
    Ok(Json(receipt))
}

async fn accept(
    db: &mut PgConnection,
    id: Uuid,
    run: Run,
    key: &str,
    event: Value,
) -> Result<Value, ApiError> {
    // Check delivery history under the run lock before consulting the current marking.
    if let Some(previous) = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2",
    )
    .bind(id)
    .bind(key)
    .fetch_optional(&mut *db)
    .await?
    {
        if previous["event"] != event || !previous["receipt"].is_object() {
            return Err(invalid(
                "This event ID was already used for a different signal",
            ));
        }
        return Ok(previous["receipt"].clone());
    }
    let native = &run.engine_metadata["native"];
    if matches!(
        run.status.as_str(),
        "success" | "error" | "cancelled" | "cancelling"
    ) || matches!(
        native["status"].as_str(),
        Some("success" | "error" | "cancelled")
    ) || native["cancel_requested"] == true
    {
        return Err(invalid("This run no longer accepts events"));
    }
    let at = Utc::now();
    let (oid, mut context, wait) = select_wait(db, id, native, &event, at).await?;
    waits::capture(&mut context, &wait, &event, at)?;
    Ok(persist(db, id, native, key, &event, (oid, context, wait)).await?)
}

pub(super) async fn persist(
    db: &mut PgConnection,
    id: Uuid,
    native: &Value,
    key: &str,
    event: &Value,
    (oid, mut context, wait): (Uuid, Value, Value),
) -> Result<Value, sqlx::Error> {
    if !native["wait_refresh_at"].is_null() {
        sqlx::query("UPDATE public.process_runs
            SET engine_metadata=jsonb_set(engine_metadata #- '{native,wait_refresh_at}' #- '{native,decision_poll_after}','{next_refresh_at}','null'::jsonb)
            WHERE id=$1").bind(id).execute(&mut *db).await?;
    }
    crate::core::websocket::notify(db, "process.wake", None, json!({"id":id})).await?;
    let receipt = json!({"run_id":id,"occurrence_id":oid,"node_key":wait["node_key"]});
    let mut payload = json!({"event":event,"receipt":receipt});
    let repeating = wait["repeating"] == true && wait["signal_ref"].is_object();
    if repeating {
        payload["received_at"] = context["wake_receipt"]["at"].clone();
    }
    let sequence: i64 = sqlx::query_scalar(
        "INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
         VALUES($1,$2,'native','run.signal.received',$3) RETURNING id::bigint",
    )
    .bind(id)
    .bind(key)
    .bind(payload)
    .fetch_one(&mut *db)
    .await?;
    if repeating {
        if let Some(fields) = context.as_object_mut() {
            fields.remove("wake_receipt");
            fields.insert("signal_tail".to_owned(), json!(sequence));
        }
    }
    sqlx::query("UPDATE public.process_node_runs SET context=$2 WHERE id=$1")
        .bind(oid)
        .bind(context)
        .execute(&mut *db)
        .await?;
    Ok(receipt)
}

async fn select_wait(
    db: &mut PgConnection,
    id: Uuid,
    native: &Value,
    event: &Value,
    at: DateTime<Utc>,
) -> Result<(Uuid, Value, Value), ApiError> {
    const MISMATCH: &str = "Expected exactly one active wait for this event and correlation";
    // A scoped boundary requires engine-side interruption, outside this worker profile.
    if native["scope_messages"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|entry| waits::matches(&entry["wait"], event))
    }) {
        return Err(invalid(MISMATCH));
    }
    let rows: Vec<(Uuid, Value, bool)> = sqlx::query_as(
        "SELECT n.id,n.context,EXISTS(SELECT 1 FROM public.process_signal_deliveries d
          WHERE d.target_occurrence_id=n.id AND d.target_scope_key IS NULL
          AND d.settled_at IS NULL AND d.emitted_at<$2)
         FROM public.process_node_runs n WHERE n.run_id=$1 AND n.status='waiting'
         AND n.context->>'pending_waits' IS NOT NULL FOR UPDATE OF n",
    )
    .bind(id)
    .bind(at)
    .fetch_all(db)
    .await?;
    let mut selected = None;
    for (oid, context, earlier_signal) in rows {
        if !context["wake_receipt"].is_null() || !context["parallel_correlation"].is_null() {
            continue;
        }
        let pending = context["pending_waits"]
            .as_array()
            .ok_or_else(|| invalid(MISMATCH))?;
        if (earlier_signal && pending.iter().any(|w| !w["signal_ref"].is_null()))
            || waits::timer_wins(pending, at)?
        {
            continue;
        }
        let mut matching = pending.iter().filter(|w| waits::matches(w, event));
        if let Some(wait) = matching.next() {
            if selected.is_some() || matching.next().is_some() {
                return Err(invalid(MISMATCH));
            }
            let wait = wait.clone();
            selected = Some((oid, context, wait));
        }
    }
    selected.ok_or_else(|| invalid(MISMATCH))
}
