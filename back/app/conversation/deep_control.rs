//! Room-scoped status, journal replay, and cancellation for native text Deep.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::contracts::InferenceError, llm::embedded_receipts::deep_schema_rejections,
        services::authorization_read::deep_pending_for_viewer,
    },
    core::params::crypto::Encryption,
};

use super::{
    approval_wait::cancel_waiting, deep_text_admission::pending_text::steerable_submission,
    execution::deep_stream,
};

const HISTORY_LIMIT: i64 = 50;

#[derive(Serialize)]
pub(crate) struct DeepRoom {
    enabled: bool,
    submissions: Vec<Submission>,
}

#[derive(Serialize)]
struct Submission {
    #[serde(flatten)]
    row: SubmissionRow,
    approvals: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Value>,
    failure: Option<Failure>,
    can_steer: bool,
}

#[derive(FromRow, Serialize)]
struct SubmissionRow {
    id: Uuid,
    session_id: Uuid,
    message_id: Uuid,
    response_message_id: Option<Uuid>,
    state: String,
    sequence: i32,
    stop_requested: bool,
    has_activity: bool,
    #[serde(skip)]
    failure_payload: Option<Value>,
    #[serde(skip)]
    preview: Option<Value>,
    #[serde(skip)]
    agent_id: i32,
    #[serde(skip)]
    requester_id: i32,
    #[serde(skip)]
    native_claude: bool,
}

#[derive(Serialize, Deserialize)]
struct Failure {
    code: FailureCode,
    #[serde(default)]
    http_status: Option<i32>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FailureCode {
    Skills,
    SkillsWorkRequired,
    Access,
    Http,
    Configuration,
    Provider,
    ToolSchema,
    Unavailable,
    Protocol,
    Quota,
    AuthorizationExpired,
    Timeout,
    Cancelled,
    EffectUnknown,
    Runtime,
    Unrecorded,
}

impl Failure {
    fn from_event(payload: Option<Value>) -> Self {
        payload
            .and_then(|value| serde_json::from_value::<Self>(value).ok())
            .filter(|failure| {
                failure
                    .http_status
                    .is_none_or(|status| (400..=599).contains(&status))
            })
            .unwrap_or(Self {
                code: FailureCode::Unrecorded,
                http_status: None,
            })
    }
}

#[derive(Serialize)]
pub(crate) struct DeepEvent {
    pub(crate) sequence: i32,
    kind: String,
    payload: Value,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Stop {
    Accepted,
    NotFound,
    Unsupported,
}

/// Read committed projections only. The caller holds the native Chat room
/// lock and has checked the actor's current role and dialogue scope.
pub(crate) async fn room(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    requester: i32,
    allow_steer: bool,
    encryption: Option<&Encryption>,
) -> Result<DeepRoom, InferenceError> {
    let enabled =
        sqlx::query_scalar("SELECT enabled FROM public.deep_room_modes WHERE room_id = $1")
            .bind(room_id)
            .fetch_optional(&mut **db)
            .await
            .map_err(storage)?
            .unwrap_or(false);
    let mut rows = sqlx::query_as::<_, SubmissionRow>(
        "SELECT d.id, s.id AS session_id, d.message_id, d.response_message_id, d.state,
                d.last_sequence AS sequence, d.stop_requested, s.agent_id, s.requester_user_id AS requester_id,
                coalesce(s.driver_code = 'claude_embedded'
                    AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb AND s.closed_at IS NULL,
                    false) AS native_claude,
                EXISTS (SELECT FROM public.deep_events e
                        WHERE e.submission_id = d.id AND e.kind = 'activity'
                          AND (e.payload->>'type' IS DISTINCT FROM 'thinking' OR
                            (s.requester_user_id=$3 AND d.id = (
                               SELECT x.id FROM deep_submissions x JOIN deep_sessions z ON z.id=x.session_id
                               WHERE z.room_id=$1 AND x.state IN ('running','completed')
                               ORDER BY (x.state='running') DESC,x.created_at DESC,x.id DESC LIMIT 1
                            )))) AS has_activity,
                (SELECT e.payload FROM public.deep_events e WHERE e.submission_id=d.id
                   AND e.sequence=d.last_sequence
                   AND e.payload ? 'preview_stream' AND NOT e.payload ? 'count') AS preview,
                (SELECT e.payload FROM public.deep_events e
                 WHERE d.state = 'failed' AND e.submission_id = d.id AND e.kind = 'failure'
                 ORDER BY e.sequence DESC LIMIT 1) AS failure_payload
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE s.room_id = $1
         ORDER BY d.created_at DESC, d.id DESC LIMIT $2",
    )
    .bind(room_id)
    .bind(HISTORY_LIMIT)
    .bind(requester)
    .fetch_all(&mut **db)
    .await
    .map_err(storage)?;
    rows.reverse();
    for row in &mut rows {
        // The events endpoint reports unavailable preview bytes. Other
        // submissions and the canonical Messenger reply remain accessible.
        if let Some(payload) = row.preview.take()
            && let Ok(count) = deep_stream::span_length(row.id, &payload).await
        {
            row.sequence = row
                .sequence
                .checked_add(count - 1)
                .ok_or(InferenceError::Storage)?;
        }
    }
    let steerable = if enabled && allow_steer {
        steerable_submission(db, room_id, requester).await?
    } else {
        None
    };
    let mut scoped = HashMap::<_, Vec<Uuid>>::new();
    for row in &rows {
        if matches!(row.state.as_str(), "waiting_approval" | "running") && row.native_claude && row.requester_id == requester {
            scoped
                .entry((row.agent_id, row.session_id))
                .or_default()
                .push(row.id);
        }
    }
    let mut pending = HashMap::new();
    for ((agent_id, session_id), submissions) in scoped {
        pending.extend(
            deep_pending_for_viewer(
                db,
                encryption,
                requester,
                agent_id,
                session_id,
                &submissions,
            )
            .await?,
        );
    }
    let owned: Vec<_> = rows.iter().filter(|row| row.requester_id == requester).map(|row| row.id).collect();
    let legacy: Vec<_> = rows.iter()
        .filter(|row| row.requester_id == requester
            && row.failure_payload.as_ref().is_some_and(|p| p["code"] == "provider"))
        .map(|row| row.id).collect();
    for id in deep_schema_rejections(db, requester, &legacy).await.map_err(storage)? {
        if let Some(row) = rows.iter_mut().find(|row| row.id == id) {
            row.failure_payload = Some(json!({"code":"tool_schema"}));
        }
    }
    let mut usage = if owned.is_empty() {
        HashMap::new()
    } else {
        crate::app::llm::run_usage::deep_usage(db, requester, &owned).await.map_err(storage)?
    };
    let submissions = rows
        .into_iter()
        .map(|mut row| {
            let failure =
                (row.state == "failed").then(|| Failure::from_event(row.failure_payload.take()));
            if row.state == "waiting_approval" {
                row.state = "running".into();
            }
            Submission {
                can_steer: steerable == Some(row.id),
                approvals: pending.remove(&row.id).unwrap_or_default(),
                usage: usage.remove(&row.id),
                row,
                failure,
            }
        })
        .collect();
    Ok(DeepRoom {
        enabled,
        submissions,
    })
}

pub(crate) async fn live_updates(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    submission: Uuid,
) -> Result<Option<tokio::sync::watch::Receiver<u64>>, sqlx::Error> {
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT e.payload FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id=d.session_id
         JOIN public.deep_events e ON e.submission_id=d.id AND e.sequence=d.last_sequence
         WHERE d.id=$1 AND s.room_id=$2 AND d.state='running' AND NOT d.stop_requested
           AND e.payload ? 'preview_stream' AND NOT e.payload ? 'count'",
    ).bind(submission).bind(room).fetch_optional(&mut **db).await?;
    payload.map(|value| deep_stream::updates(submission, &value)).transpose()
}

pub(crate) async fn events(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    submission_id: Uuid,
    after: i64,
    limit: i64,
    viewer: Option<(i32, &Encryption)>,
) -> Result<Option<Vec<DeepEvent>>, sqlx::Error> {
    let requester: Option<(i32, bool)> = sqlx::query_as(
        "SELECT s.requester_user_id, COALESCE(d.id = (
            SELECT x.id FROM deep_submissions x JOIN deep_sessions z ON z.id=x.session_id
            WHERE z.room_id=$2 AND x.state IN ('running','completed')
            ORDER BY (x.state='running') DESC,x.created_at DESC,x.id DESC LIMIT 1
         ),false) FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.room_id = $2",
    )
    .bind(submission_id)
    .bind(room_id)
    .fetch_optional(&mut **db)
    .await?;
    let Some((requester, current)) = requester else {
        return Ok(None);
    };
    let key = viewer.filter(|(user, _)| current && *user == requester).map(|(_, key)| key);
    let rows = sqlx::query_as::<_, (i32, String, Value, Option<String>)>(
        "SELECT e.sequence, e.kind, e.payload,
           CASE WHEN e.kind='text' AND e.payload ? 'reply_hash' AND d.state='completed' THEN
               (SELECT m.text FROM public.messenger_messages m
                WHERE m.id=d.response_message_id AND m.messenger_room_id=s.room_id
                  AND m.deleted_at IS NULL AND m.direction='outbound' AND m.status='accepted')
           END
         FROM public.deep_events e JOIN public.deep_submissions d ON d.id = e.submission_id
         JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.room_id = $2
           AND (e.sequence > $3::bigint OR (e.sequence=d.last_sequence
                AND e.payload ? 'preview_stream' AND NOT e.payload ? 'count'))
         ORDER BY e.sequence LIMIT $4",
    )
    .bind(submission_id)
    .bind(room_id)
    .bind(after)
    .bind(limit)
    .fetch_all(&mut **db)
    .await?;
    let mut events = Vec::with_capacity(rows.len());
    for (sequence, kind, mut payload, reply) in rows {
        if events.len() >= limit as usize {
            break;
        }
        if payload.get("preview_stream").is_some() {
            let count = deep_stream::span_length(submission_id, &payload).await?;
            let first = if payload.get("count").is_some() {
                i64::from(sequence) - i64::from(count) + 1
            } else {
                i64::from(sequence)
            };
            if first <= 0 || first + i64::from(count) - 1 > i64::from(i32::MAX) {
                return Err(sqlx::Error::Protocol("Invalid Deep sequence".into()));
            }
            let offset = after.saturating_sub(first - 1).clamp(0, i64::from(count));
            let end = offset
                .saturating_add(limit - events.len() as i64)
                .min(i64::from(count));
            if kind == "activity" && key.is_none() {
                if offset < end {
                    events.push(DeepEvent {
                        sequence: (first + i64::from(count) - 1) as i32,
                        kind,
                        payload: json!({"type":"omitted"}),
                    });
                }
                continue;
            }
            let page =
                deep_stream::page(submission_id, &payload, offset as u64, end as u64).await?;
            for (index, content) in page.into_iter().enumerate() {
                let part = if kind == "activity" {
                    key.and_then(|k| k.decrypt(&content).ok())
                        .and_then(|plain| serde_json::from_str::<(Uuid, Uuid, String, bool)>(&plain).ok())
                        .filter(|(id, block, _, _)| *id == submission_id && payload["activity_ref"] == json!(block))
                        .map(|(_, block, text, done)| json!({
                            "type":"thinking", "activity_ref":block, "content":text,
                            "activity_state":if done { "completed" } else { "running" }
                        }))
                        .unwrap_or_else(|| json!({"type":"omitted"}))
                } else {
                    json!({"content":content})
                };
                events.push(DeepEvent {
                    sequence: (first + offset + index as i64) as i32,
                    kind: kind.clone(),
                    payload: part,
                });
            }
            continue;
        }
        if kind == "text"
            && (payload.get("run_file").is_some() || payload.get("reply_hash").is_some())
        {
            let parts =
                super::execution::deep_stream::read_text(submission_id, &payload, reply.as_deref())
                    .await?;
            let start = sequence - parts.len() as i32;
            if start < 0 {
                return Err(sqlx::Error::Protocol("Invalid Deep sequence".into()));
            }
            for (index, content) in parts.into_iter().enumerate() {
                let sequence = start + index as i32 + 1;
                if i64::from(sequence) > after && events.len() < limit as usize {
                    events.push(DeepEvent {
                        sequence,
                        kind: "text".into(),
                        payload: json!({"content":content}),
                    });
                }
            }
            continue;
        }
        if kind == "failure" {
            if payload["code"] == "provider" && viewer.is_some_and(|(user, _)| user == requester)
                && !deep_schema_rejections(db, requester, &[submission_id]).await?.is_empty()
            {
                payload = json!({"code":"tool_schema"});
            }
            payload = json!(Failure::from_event(Some(payload)));
        }
        events.push(DeepEvent {
            sequence,
            kind,
            payload,
        });
    }
    Ok(Some(events))
}

#[derive(FromRow)]
struct StopTarget {
    state: String,
    stop_requested: bool,
    lease_token: Option<Uuid>,
    current: bool,
    native_text: bool,
    has_reply: bool,
    run: Option<Uuid>,
    managed: bool,
}

/// The caller holds the room lock from journal admission to inference reservation.
/// A completion that committed first keeps its reply. Otherwise use the same
/// stop boundary as Chat, without overlapping a predecessor's in-flight effects.
pub(super) async fn supersede_unanswered(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    requester: i32,
    replacement: Uuid,
    encryption: Option<&Encryption>,
) -> Result<bool, InferenceError> {
    let older: Vec<Uuid> = sqlx::query_scalar(
        "SELECT d.id FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id=d.session_id AND s.closed_at IS NULL
         JOIN public.messenger_messages input ON input.id=d.message_id
         JOIN public.messenger_messages replacement ON replacement.id=$3
         WHERE s.room_id=$1 AND s.requester_user_id=$2
           AND input.journal_position<replacement.journal_position
           AND d.state IN ('queued','running','waiting_approval')
         ORDER BY input.journal_position",
    )
    .bind(room_id)
    .bind(requester)
    .bind(replacement)
    .fetch_all(&mut **db)
    .await
    .map_err(storage)?;
    for submission in older {
        if stop(db, room_id, submission, encryption).await? != Stop::Accepted {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Honor the ordering used by terminal projection: acquire room authority
/// first, then lock the submission to see either its accepted reply or stop.
pub(crate) async fn stop(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    submission_id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<Stop, InferenceError> {
    let target = sqlx::query_as::<_, StopTarget>(
        "SELECT d.state,d.stop_requested,d.lease_token,
                coalesce(s.driver_code='openai_messages',false) AS managed,
                (SELECT i.id FROM public.llm_inferences i
                 WHERE i.id=CASE WHEN pg_input_is_valid(d.inference_admission->>'claim','uuid')
                                 THEN (d.inference_admission->>'claim')::uuid END
                   AND i.request ? 'run_file' AND i.authority->>'source_kind'='conversation'
                   AND i.authority#>>'{origin_claim,driver}'=s.driver_code
                   AND i.authority#>'{origin_claim,submission_id}'=to_jsonb(d.id)
                   AND i.authority#>'{origin_claim,session_id}'=to_jsonb(s.id)
                   AND i.requester_user_id=s.requester_user_id) AS run,
                coalesce(d.lease_until > clock_timestamp(), false) AND d.lease_token IS NOT NULL AS current,
                coalesce(
                    s.target#>'{metadata,rust_native_text}' = 'true'::jsonb
                    AND (s.driver_code IN ('internal', 'claude_embedded') OR (s.driver_code='openai_messages' AND d.inference_admission ? 'native_external'))
                    AND NOT s.fork_pending
                    AND ((s.workspace_id IS NULL AND NOT s.workspace_bound)
                         OR (s.driver_code='claude_embedded' AND s.workspace_bound
                             AND s.workspace_id IS NOT NULL AND s.target#>'{metadata,rust_checkout}' IS NOT NULL)),
                    false
                ) AS native_text,
                d.response_message_id IS NOT NULL OR EXISTS (
                    SELECT FROM public.messenger_messages reply
                    JOIN public.messenger_messages input ON input.id = d.message_id
                    WHERE reply.messenger_room_id = s.room_id AND reply.connection_id = input.connection_id
                      AND reply.platform = 'internal' AND reply.direction = 'outbound'
                      AND reply.status = 'accepted' AND reply.reply_to = input.remote_message_id
                      AND reply.metadata->>'deep_session' = s.id::text
                      AND reply.metadata->>'deep_submission' = d.id::text
                ) AS has_reply
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.room_id = $2
         FOR UPDATE OF d",
    )
    .bind(submission_id)
    .bind(room_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some(target) = target else {
        return Ok(Stop::NotFound);
    };
    if target.has_reply
        || matches!(
            target.state.as_str(),
            "completed" | "failed" | "interrupted" | "cancelled" | "steered"
        )
    {
        return Ok(Stop::Accepted);
    }
    if !target.native_text {
        return Ok(Stop::Unsupported);
    }
    if target.state == "waiting_approval" {
        let Some(encryption) = encryption else {
            return Ok(Stop::Unsupported);
        };
        return match cancel_waiting(db, encryption, room_id, submission_id).await {
            Ok(true) => {
                crate::core::websocket::notify(db, "conversation.wake", None, Value::Null).await.map_err(storage)?;
                if let Some(run) = target.run {
                    crate::app::llm::store::profile_controls::round_changed(db, run).await?;
                }
                Ok(Stop::Accepted)
            }
            Ok(false) | Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => {
                Ok(Stop::Unsupported)
            }
            Err(error) => Err(error),
        };
    }
    let (state, stopped) = match target.state.as_str() {
        "queued" => ("cancelled", false),
        "running" if target.current => ("running", true),
        "running" => ("interrupted", true),
        _ => return Ok(Stop::Unsupported),
    };
    if target.state == "running" {
        deep_stream::seal(db, submission_id).await?;
        if state == "running" && target.stop_requested {
            return Ok(Stop::Accepted);
        }
    }
    sqlx::query(
        "UPDATE public.deep_submissions
         SET state = $2, stop_requested = $3,
             lease_until = CASE WHEN $2 = 'running' THEN lease_until END,
             lease_token = CASE WHEN $2 = 'running' THEN lease_token END,
             inference_admission = CASE WHEN state='queued' AND NOT $4 THEN NULL ELSE inference_admission END
         WHERE id = $1",
    )
    .bind(submission_id)
    .bind(state)
    .bind(stopped)
    .bind(target.run.is_some())
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    if state != "running" {
        crate::core::websocket::notify(db, "conversation.wake", None, Value::Null).await.map_err(storage)?;
    }
    // A current sender observes stop_requested and settles the same run.
    // A queued or expired sender has no worker left to publish that decision.
    if let Some(run) = target.run {
        if target.managed && state != "running" {
            crate::app::agent::execution::managed::cancel(db, run)
                .await
                .map_err(super::execution::store_error)?;
        } else {
            crate::app::llm::store::profile_controls::round_changed(db, run).await?;
        }
    } else if state == "running" && let Some(run) = target.lease_token {
        // Older admissions have no file-backed execution state to publish.
        crate::app::llm::store::notify_changed(db, run)
            .await
            .map_err(super::execution::store_error)?;
    }
    Ok(Stop::Accepted)
}

fn storage(error: sqlx::Error) -> InferenceError {
    let sqlstate = error.as_database_error().and_then(|error| error.code());
    tracing::warn!(
        sqlstate = sqlstate.as_deref().unwrap_or("unknown"),
        "Could not read or update Deep state"
    );
    InferenceError::Storage
}
