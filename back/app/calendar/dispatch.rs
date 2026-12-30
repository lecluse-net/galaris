//! Durably deliver due Calendar actions to Work or Process without a separate admission
//! transaction. Never adopt a trigger currently leased by the legacy runtime.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgConnection, PgPool};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    event_store as store, ical,
    journal::decrypt,
    router::{begin_execution, invalid, missing},
};
use crate::{
    app::{
        process::{scheduled_admission as process_admission, scheduled_status as process},
        work::{
            scheduled_admission::{CalendarDraft, admit_calendar, calendar_receipts},
            scheduled_status as work,
        },
    },
    core::{
        events::Fact,
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};

#[derive(Deserialize, Serialize)]
struct Snapshot {
    agent_id: i32,
    label: String,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    payload: Value,
}

#[derive(FromRow)]
struct Trigger {
    id: Uuid,
    event_revision: i32,
    recurrence_key: String,
    action_key: String,
    action_revision: Option<i32>,
    launch_number: i32,
    created_at: DateTime<Utc>,
    occurrence_at: DateTime<Utc>,
    max_lateness_minutes: i32,
    dispatch_encrypted: String,
    status: String,
    work_id: Option<Uuid>,
    process_run_id: Option<Uuid>,
}

const TRIGGER:&str="SELECT id,event_revision,recurrence_key,action_key,action_revision,launch_number,created_at,occurrence_at,
    max_lateness_minutes,dispatch_encrypted,status,work_id,process_run_id FROM public.calendar_triggers";

fn local_snapshot(trigger: &Trigger, key: &Encryption) -> Result<Snapshot, ApiError> {
    let value = decrypt(trigger.dispatch_encrypted.clone(), Some(key))?;
    let mut snapshot: Snapshot =
        serde_json::from_str(&value).map_err(|_| invalid("Invalid Calendar reminder snapshot"))?;
    if snapshot.payload.is_null() {
        snapshot.payload = json!({});
    }
    if !snapshot.payload.is_object() {
        return Err(invalid("Invalid Calendar reminder snapshot"));
    }
    Ok(snapshot)
}

#[derive(FromRow)]
struct Action {
    revision: i32,
    instructions_encrypted: String,
}

async fn action(
    db: &mut PgConnection,
    event: Uuid,
    name: &str,
) -> Result<Option<Action>, ApiError> {
    let Ok(id) = Uuid::parse_str(name) else {
        return Ok(None);
    };
    Ok(sqlx::query_as(
        "SELECT revision,instructions_encrypted FROM public.calendar_actions
      WHERE id=$1 AND event_id=$2 AND active AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(event)
    .fetch_optional(db)
    .await?)
}

async fn status(
    db: &mut PgConnection,
    id: Uuid,
    state: &str,
    reason: &str,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE public.calendar_triggers SET status=$2,error_message=$3,lease_token=NULL,lease_expires_at=NULL
        WHERE id=$1").bind(id).bind(state).bind(reason).execute(db).await?;
    Ok(())
}

pub(super) async fn wake(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "calendar.wake", None, Value::Null).await
}

// Look ahead to the clock's five-minute reconciliation. Keep the indexed
// occurrence range, but order by eligibility so leased rows cannot fill a
// page ahead of an alarm that is already due. PostgreSQL supplies the delay.
/// Validate the exact submitted reminder before contacting the external
/// workflow. A launch key without a live Calendar receipt confers no access.
pub(crate) async fn owns_process(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    trigger: Uuid,
    run: Uuid,
    by_agent: bool,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT t.id FROM public.calendar_triggers t
         JOIN public.calendar_events e ON e.id=t.event_id AND e.calendar_id=t.calendar_id
         JOIN public.calendar_feeds f ON f.id=t.calendar_id
         JOIN public.connections c ON c.id=f.connection_id AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$3 AND t.process_run_id=$4 AND t.status='submitted' AND t.work_id IS NULL
           AND e.deleted_at IS NULL AND e.process_definition_id=$2 AND e.process_scheduled_by_agent=$5
           AND c.agent_id=$1 AND f.active AND f.actions_enabled AND f.deleted_at IS NULL
         FOR SHARE OF t,e,f,c,a"
    ).bind(agent).bind(definition).bind(trigger).bind(run).bind(by_agent)
        .fetch_optional(db).await?.is_some())
}

pub(super) async fn upcoming(pool: &PgPool) -> Result<Vec<(i32, Uuid, Uuid, i32, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.id,t.event_id,t.id,a.user_id,
             ceil(extract(epoch FROM greatest(now(),t.occurrence_at,t.lease_expires_at)-now())*1000)::bigint
         FROM public.calendar_triggers t
         JOIN public.calendar_feeds f ON f.id=t.calendar_id
         JOIN public.connections c ON c.id=f.connection_id AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE f.active AND f.actions_enabled AND f.deleted_at IS NULL
           AND t.occurrence_at<=now()+interval '5 minutes' AND t.status IN ('scheduled','pending','error')
           AND t.completed_at IS NULL AND t.work_id IS NULL AND t.process_run_id IS NULL
           AND (t.lease_expires_at IS NULL OR t.lease_expires_at<=now()+interval '5 minutes')
         ORDER BY greatest(now(),t.occurrence_at,t.lease_expires_at),t.occurrence_at,t.id LIMIT 100",
    )
    .fetch_all(pool)
    .await
}

pub(crate) async fn serve(pool: PgPool, key: Arc<Encryption>, shutdown: CancellationToken) {
    let mut tick = crate::app::signals::CALENDAR.clock(Duration::from_secs(15));
    let mut horizon = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(15),
        Duration::from_secs(3600),
    );
    horizon.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let maintain = tokio::select! {
            _=shutdown.cancelled()=>break,
            _=tick.tick()=>false,
            _=horizon.tick()=>true,
        };
        let _permit = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            permit = crate::core::health::rollout::admitted() => permit,
        };
        if maintain {
            if let Err(error) = refresh_horizon(&pool, &key, &shutdown).await {
                tracing::warn!(?error,"Calendar reminder horizon could not be refreshed");
            }
            continue;
        }
        let started = tokio::time::Instant::now();
        match upcoming(&pool).await {
            Ok(due) => {
                // Only an active batch can leave locked or retryable rows.
                if due.first().is_some_and(|row| row.4 == 0) {
                    tick.retry();
                }
                for (feed, event, trigger, user, wait_ms) in due {
                    if wait_ms > 0 {
                        tick.after(Duration::from_millis(wait_ms as u64).saturating_sub(started.elapsed()));
                        break;
                    }
                    if shutdown.is_cancelled() {
                        break;
                    }
                    if let Err(error) = admit(&pool, &key, feed, event, trigger, user).await {
                        tracing::warn!(%trigger, ?error, "Calendar reminder admission transaction failed");
                    }
                }
            }
            Err(error) => {
                tick.retry();
                tracing::warn!(%error,"Calendar reminder scan failed");
            }
        }
    }
}

async fn refresh_horizon(
    pool: &PgPool,
    key: &Encryption,
    shutdown: &CancellationToken,
) -> Result<(), ApiError> {
    let midnight = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or_else(ApiError::internal)?
        .and_utc();
    let lower = midnight - TimeDelta::days(7);
    let threshold = midnight + TimeDelta::days(365);
    let upper = midnight + TimeDelta::days(366);
    let rows: Vec<(i32,Uuid,i32)>=sqlx::query_as(
        "SELECT f.id,e.id,a.user_id FROM public.calendar_events e
        JOIN public.calendar_feeds f ON f.id=e.calendar_id AND f.active AND f.actions_enabled AND f.deleted_at IS NULL
        JOIN public.connections c ON c.id=f.connection_id AND c.active
        JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
        WHERE e.deleted_at IS NULL AND (NOT e.has_actions OR
           e.recurring AND (e.actions_planned_until IS NULL OR e.actions_planned_until<$1))
        ORDER BY e.actions_planned_until NULLS FIRST,e.id"
    ).bind(threshold).fetch_all(pool).await?;
    for (calendar, event, user) in rows {
        if shutdown.is_cancelled() {
            break;
        }
        let result=async {
            let mut tx=pool.begin().await?;
            let feed=store::feed(&mut tx,calendar,user,false,true).await?;
            if !feed.active || !feed.actions_enabled || !feed.connection_active { return Ok::<(),ApiError>(()); }
            let row=store::by_id(&mut tx,calendar,event,true).await?;
            let pending:bool=sqlx::query_scalar("SELECT NOT has_actions OR recurring AND
                (actions_planned_until IS NULL OR actions_planned_until<$2) FROM public.calendar_events WHERE id=$1")
                .bind(event).bind(threshold).fetch_one(&mut *tx).await?;
            if pending && !row.deleted {
                let root=store::document(&mut tx,&row,key).await?;
                store::project(&mut tx,&feed,&row,&root,key,(lower,upper),true).await?;
            }
            tx.commit().await?;
            Ok(())
        }.await;
        if let Err(error) = result {
            tracing::warn!(%event,?error,"Calendar event could not be expanded for dispatch");
        }
    }
    prune(pool).await
}

async fn prune(pool: &PgPool) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    let events: Vec<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM public.calendar_events e
        WHERE EXISTS(SELECT FROM public.calendar_projection_windows w
            WHERE w.event_id=e.id AND w.built_at<now()-interval '30 days')
        ORDER BY e.id LIMIT 100 FOR UPDATE OF e SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;
    if events.is_empty() {
        tx.commit().await?;
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM public.calendar_projection_windows WHERE event_id=ANY($1)
        AND built_at<now()-interval '30 days'",
    )
    .bind(&events)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM public.calendar_occurrences o WHERE o.event_id=ANY($1) AND NOT EXISTS(
        SELECT FROM public.calendar_projection_windows w WHERE w.event_id=o.event_id
        AND w.event_revision=o.event_revision AND w.start_at<=o.end_at AND w.end_at>o.start_at)",
    )
    .bind(events)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn admit(
    pool: &PgPool,
    key: &Encryption,
    calendar: i32,
    event_id: Uuid,
    trigger: Uuid,
    user: i32,
) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    let feed = store::feed(&mut tx, calendar, user, false, true).await?;
    let event = store::by_id(&mut tx, calendar, event_id, true).await?;
    // The trigger is selected again under the same feed/event/trigger lock
    // order as synchronization, edits, and relaunch.
    let row:Option<Trigger>=sqlx::query_as(sqlx::AssertSqlSafe(format!("{TRIGGER}
        WHERE id=$1 AND event_id=$2 AND calendar_id=$3 AND occurrence_at<=now()
          AND completed_at IS NULL AND work_id IS NULL AND process_run_id IS NULL
          AND status IN ('scheduled','pending','error') AND (lease_expires_at IS NULL OR lease_expires_at<=now())
        FOR NO KEY UPDATE SKIP LOCKED")))
        .bind(trigger).bind(event.id).bind(calendar).fetch_optional(&mut *tx).await?;
    let Some(row) = row else {
        return Ok(());
    };
    let mut snapshot = local_snapshot(&row, key)?;
    if !feed.active
        || !feed.actions_enabled
        || !feed.connection_active
        || event.deleted
        || event.conflict
        || row.event_revision != event.revision
        || snapshot.agent_id
            != feed
                .agent_id
                .ok_or_else(|| conflict("Agent required for dispatch"))?
    {
        status(
            &mut tx,
            trigger,
            "cancelled",
            if event.conflict {
                "sync_conflict"
            } else {
                "stale_context"
            },
        )
        .await?;
        Fact::CalendarActionCancelled.commit(tx).await?;
        return Ok(());
    }
    if row.action_key != "event:start" && !row.action_key.starts_with("ical:") {
        let action = action(&mut tx, event.id, &row.action_key).await?;
        if action.as_ref().map(|action| action.revision) != row.action_revision || action.is_none()
        {
            status(&mut tx, trigger, "cancelled", "stale_context").await?;
            Fact::CalendarActionCancelled.commit(tx).await?;
            return Ok(());
        }
        snapshot.instructions = decrypt(
            action.expect("checked action").instructions_encrypted,
            Some(key),
        )?;
    } else {
        snapshot.instructions = String::new();
    }
    let root = store::document(&mut tx, &event, key).await?;
    let zone = feed.zone()?;
    let Some(component) =
        ical::find_occurrence(&root, zone, &row.recurrence_key).map_err(invalid)?
    else {
        status(&mut tx, trigger, "cancelled", "stale_context").await?;
        Fact::CalendarActionCancelled.commit(tx).await?;
        return Ok(());
    };
    let observed = ical::occurrence(&component, zone).map_err(invalid)?;
    if observed.status.eq_ignore_ascii_case("CANCELLED") {
        status(&mut tx, trigger, "cancelled", "stale_context").await?;
        Fact::CalendarActionCancelled.commit(tx).await?;
        return Ok(());
    }
    let now = Utc::now();
    // A historical import is not a request to execute past appointments.
    // Once scheduled, an alarm survives a worker outage without an
    // implicit expiration. Only explicit actions carry a lateness policy.
    if row.action_revision.is_none()
        && row.launch_number == 0
        && row.created_at > row.occurrence_at
        && row.created_at > observed.end
    {
        status(&mut tx, trigger, "skipped", "historical_event").await?;
        Fact::CalendarActionSkipped.commit(tx).await?;
        return Ok(());
    }
    let mut scheduled = row.occurrence_at;
    let grace = TimeDelta::minutes(i64::from(row.max_lateness_minutes));
    if row.action_revision.is_some() && row.launch_number == 0 && now - row.occurrence_at > grace {
        if row.occurrence_at >= observed.start || now - observed.start > grace {
            status(&mut tx, trigger, "skipped", "deadline_missed").await?;
            Fact::CalendarActionSkipped.commit(tx).await?;
            return Ok(());
        }
        snapshot.payload["missed_notification_at"] = json!(row.occurrence_at);
        scheduled = observed.start;
        snapshot.payload["fallback_at"] = json!(scheduled);
        if scheduled > now {
            let encrypted =
                key.encrypt(&serde_json::to_string(&snapshot).map_err(|_| ApiError::internal())?);
            sqlx::query("UPDATE public.calendar_triggers SET status='scheduled',occurrence_at=$2,dispatch_encrypted=$3,
              lease_token=NULL,lease_expires_at=NULL WHERE id=$1").bind(trigger).bind(scheduled).bind(encrypted).execute(&mut *tx).await?;
            wake(&mut tx).await?;
            tx.commit().await?;
            return Ok(());
        }
    }
    let master = &root.children[ical::master(&root).map_err(invalid)?];
    snapshot.payload["event"] = json!(observed);
    snapshot.payload["contact_id"] = json!(event.contact_id);
    snapshot.payload["contact_uri"] =
        json!(event.contact_id.map(|c| format!("galaris://contact/{c}")));
    snapshot.payload["event_recurrence"] = json!({"rrule":master.get("RRULE").map(|p| &p.value),
        "rdates":ical::recurrence_dates(master,"RDATE",zone).map_err(invalid)?,
        "exdates":ical::recurrence_dates(master,"EXDATE",zone).map_err(invalid)?});
    snapshot.payload["calendar_source_kind"] = json!(feed.source_kind);
    snapshot.payload["calendar_timezone"] = json!(feed.timezone);
    snapshot.payload["is_alarm"] = json!(row.action_key.starts_with("ical:"));
    snapshot.payload["calendar_sync_state"] = json!(store::sync_state(&feed, &event));
    snapshot.payload["calendar_last_synced_at"] = json!(feed.last_synced_at);
    snapshot.payload["calendar_sync_error"] = json!(feed.last_error);
    snapshot.payload["admitted_at"] = json!(now);
    let encrypted =
        key.encrypt(&serde_json::to_string(&snapshot).map_err(|_| ApiError::internal())?);
    let mut attempt = tx.begin().await?;
    let outcome = if let Some(definition) = event.process_definition_id {
        match process_admission::admit_calendar(
            &mut attempt,
            feed.agent_id
                .ok_or_else(|| conflict("Agent required for dispatch"))?,
            definition,
            trigger,
            event.process_scheduled_by_agent,
        )
        .await
        {
            Ok(run) => {
                attempt.commit().await?;
                sqlx::query("UPDATE public.calendar_triggers SET process_run_id=$2,occurrence_at=$3,dispatch_encrypted=$4,
                     status='submitted',error_message=NULL,completed_at=$5,lease_token=NULL,lease_expires_at=NULL
                     WHERE id=$1")
                    .bind(trigger).bind(run).bind(scheduled).bind(encrypted).bind(now).execute(&mut *tx).await?;
                Fact::CalendarActionSubmitted
            }
            Err(error) => {
                attempt.rollback().await?;
                match error {
                    process_admission::Error::Storage(error) => {
                        tracing::warn!(%trigger, %error, "Calendar Process admission could not be committed");
                        status(&mut tx, trigger, "error", "process_admission_failed").await?;
                    }
                    process_admission::Error::Unsupported | process_admission::Error::Unavailable => {
                        if matches!(error, process_admission::Error::Unsupported) {
                            tracing::warn!(%trigger, definition, "Calendar Process is outside the Rust execution profile");
                        }
                        sqlx::query("UPDATE public.calendar_triggers SET status='error',
                            error_message='process_unavailable',completed_at=$2,
                            lease_token=NULL,lease_expires_at=NULL WHERE id=$1")
                            .bind(trigger).bind(now).execute(&mut *tx).await?;
                    }
                }
                Fact::CalendarActionFailed
            }
        }
    } else {
        match admit_calendar(
            pool,
            &mut attempt,
            key,
            CalendarDraft {
                trigger,
                agent: feed
                    .agent_id
                    .ok_or_else(|| conflict("Agent required for dispatch"))?,
                label: &snapshot.label,
                instructions: &snapshot.instructions,
                context: &snapshot.payload,
            },
        )
        .await
        {
            Ok(work) => {
                attempt.commit().await?;
                sqlx::query("UPDATE public.calendar_triggers SET work_id=$2,occurrence_at=$3,dispatch_encrypted=$4,
                   status='submitted',error_message=NULL,completed_at=$5,lease_token=NULL,lease_expires_at=NULL
                   WHERE id=$1").bind(trigger).bind(work).bind(scheduled).bind(encrypted).bind(now).execute(&mut *tx).await?;
                Fact::CalendarActionSubmitted
            }
            Err(error) => {
                attempt.rollback().await?;
                tracing::warn!(%trigger,kind=?std::mem::discriminant(&error), "Calendar Work was not admitted");
                status(&mut tx, trigger, "error", "work_admission_failed").await?;
                Fact::CalendarActionFailed
            }
        }
    };
    // A retryable error remains eligible on subsequent polls. Emit the
    // transition once, and still report a later successful submission.
    outcome.commit_if(tx, outcome != Fact::CalendarActionFailed || row.status != "error").await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Relaunch {
    request_key: Uuid,
    expected_event_revision: i32,
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

pub(super) async fn relaunch(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((calendar, trigger)): Path<(i32, Uuid)>,
    Json(data): Json<Relaunch>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if data.expected_event_revision < 1 {
        return Err(invalid("Expected a positive Calendar event revision"));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let (mut tx, global, process_allowed) = begin_execution(&state, &actor, &headers, true).await?;
    let feed = store::feed(&mut tx, calendar, actor.user.id, global, true).await?;
    if !feed.active || !feed.actions_enabled || !feed.connection_active {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Calendar actions are unavailable",
        ));
    }
    let (result, created) = schedule_relaunch(
        &mut tx, &feed, trigger, data, key, process_allowed,
    ).await?;
    Fact::CalendarActionRelaunched.commit_if(tx, created).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

/// Admission, edits and synchronization acquire feed, event and trigger locks
/// in this order. A replay returns the original receipt without another wake.
async fn schedule_relaunch(
    db: &mut PgConnection,
    feed: &store::Feed,
    trigger: Uuid,
    data: Relaunch,
    key: &Encryption,
    process_allowed: bool,
) -> Result<(Value, bool), ApiError> {
    let calendar = feed.id;
    let event = store::lock_trigger_event(db, calendar, trigger).await?;
    if event.deleted || event.conflict || event.revision != data.expected_event_revision {
        return Err(conflict("Calendar event changed"));
    }
    if event.process_definition_id.is_some() && !process_allowed {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Process launch permission is required"));
    }
    let id = Uuid::new_v5(&trigger, data.request_key.to_string().as_bytes());
    let rows: Vec<Trigger> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{TRIGGER} WHERE id=ANY($1) AND event_id=$2 AND calendar_id=$3 ORDER BY id FOR UPDATE"
    ))).bind(&[trigger, id][..]).bind(event.id).bind(calendar).fetch_all(&mut *db).await?;
    let original = rows.iter().find(|row| row.id == trigger)
        .ok_or_else(|| missing("Calendar execution not found"))?;
    if let Some(row) = rows.iter().find(|row| row.id == id) {
        return Ok((json!({
            "id":id,
            "work_uri":row.work_id.map(|w| format!("galaris://work/{w}")),
            "task_uri":row.work_id.map(|w| format!("galaris://task/{w}")),
            "process_run_id":if process_allowed {row.process_run_id} else {None},
            "state":row.status
        }), false));
    }
    let agent = feed.agent_id.ok_or_else(|| conflict("Agent required for dispatch"))?;
    let previous_work = match (original.work_id, original.process_run_id) {
        (None, None) => calendar_receipts(
            db,
            agent,
            &[trigger],
        )
        .await?
        .get(&trigger)
        .copied(),
        (work_id, _) => work_id,
    };
    if let Some(run) = original.process_run_id {
        let states = process::inspect(
            db,
            agent,
            &[run],
        )
        .await?;
        if !states
            .get(&run)
            .is_some_and(|s| matches!(s.execution_state(), "done" | "error" | "cancelled"))
        {
            return Err(conflict("The previous process is active or unavailable"));
        }
    } else if let Some(id) = previous_work {
        let states = work::inspect(
            db,
            agent,
            &[id],
        )
        .await?;
        if !states
            .get(&id)
            .is_some_and(|s| matches!(s.execution_state(), "done" | "error"))
        {
            return Err(conflict("The previous work is active or unavailable"));
        }
    } else if !matches!(original.status.as_str(), "error" | "cancelled" | "skipped") {
        return Err(conflict("The original execution has not finished"));
    }
    let root = store::document(db, &event, key).await?;
    let zone = feed.zone()?;
    let component = ical::find_occurrence(&root, zone, &original.recurrence_key)
        .map_err(invalid)?
        .ok_or_else(|| missing("Calendar occurrence not found"))?;
    let occurrence = ical::occurrence(&component, zone).map_err(invalid)?;
    if occurrence.status.eq_ignore_ascii_case("CANCELLED") {
        return Err(conflict("Calendar occurrence is cancelled"));
    }
    let action_revision = if original.action_key.starts_with("ical:") {
        if !occurrence
            .alarms
            .iter()
            .any(|alarm| alarm.key == original.action_key)
        {
            return Err(conflict("The calendar alarm no longer exists"));
        }
        None
    } else if original.action_key == "event:start" {
        None
    } else {
        Some(
            action(db, event.id, &original.action_key)
                .await?
                .ok_or_else(|| conflict("The calendar action no longer exists"))?
                .revision,
        )
    };
    let number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(launch_number),0)+1 FROM public.calendar_triggers
           WHERE event_id=$1 AND recurrence_key=$2 AND action_key=$3",
    )
    .bind(event.id)
    .bind(&original.recurrence_key)
    .bind(&original.action_key)
    .fetch_one(&mut *db)
    .await?;
    let mut snapshot = local_snapshot(original, key)?;
    snapshot.payload["triggered_at"] = json!(Utc::now());
    let encrypted =
        key.encrypt(&serde_json::to_string(&snapshot).map_err(|_| ApiError::internal())?);
    let fingerprint = ical::digest(&format!(
        "{}:{}:{}:{number}",
        event.id, original.recurrence_key, original.action_key
    ));
    sqlx::query("INSERT INTO public.calendar_triggers (id,calendar_id,event_id,recurrence_key,action_key,action_revision,
                launch_number,event_revision,fingerprint,event_uid,occurrence_at,dispatch_encrypted,status)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,clock_timestamp(),$11,'scheduled')")
        .bind(id).bind(calendar).bind(event.id).bind(&original.recurrence_key).bind(&original.action_key).bind(action_revision)
        .bind(number).bind(event.revision).bind(fingerprint).bind(&event.uid).bind(encrypted).execute(&mut *db).await?;
    wake(db).await?;
    Ok((json!({"id":id,"work_uri":null,"task_uri":null,"process_run_id":null,"state":"scheduled"}), true))
}
