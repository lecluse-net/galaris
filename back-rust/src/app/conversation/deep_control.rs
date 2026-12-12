//! Room-scoped status, journal replay, and cancellation for native text Deep.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        harness::contracts::InferenceError, services::authorization_read::deep_pending_for_viewer,
    },
    core::params::crypto::Encryption,
};

use super::{
    approval_wait::cancel_waiting, deep_text_admission::pending_text::steerable_submission,
};

mod fork;
pub(crate) use fork::{ForkError, coexist_forkable_replies, fork_text, forkable_replies};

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
    failure: Option<Failure>,
    can_fork: bool,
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

#[derive(FromRow, Serialize)]
pub(crate) struct DeepEvent {
    sequence: i32,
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
                        WHERE e.submission_id = d.id AND e.kind = 'activity') AS has_activity,
                (SELECT e.payload FROM public.deep_events e
                 WHERE d.state = 'failed' AND e.submission_id = d.id AND e.kind = 'failure'
                 ORDER BY e.sequence DESC LIMIT 1) AS failure_payload
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE s.room_id = $1
         ORDER BY d.created_at DESC, d.id DESC LIMIT $2",
    )
    .bind(room_id)
    .bind(HISTORY_LIMIT)
    .fetch_all(&mut **db)
    .await
    .map_err(storage)?;
    rows.reverse();
    let candidates: Vec<Uuid> = rows
        .iter()
        .filter(|row| row.state == "completed" && row.response_message_id.is_some())
        .map(|row| row.id)
        .collect();
    let forkable = forkable_replies(db, room_id, requester, &candidates)
        .await
        .map_err(storage)?;
    let steerable = if enabled && allow_steer {
        steerable_submission(db, room_id, requester).await?
    } else {
        None
    };
    let mut scoped = HashMap::<_, Vec<Uuid>>::new();
    for row in &rows {
        if row.state == "waiting_approval" && row.native_claude && row.requester_id == requester {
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
    let submissions = rows
        .into_iter()
        .map(|mut row| {
            let failure =
                (row.state == "failed").then(|| Failure::from_event(row.failure_payload.take()));
            if row.state == "waiting_approval" {
                row.state = "running".into();
            }
            Submission {
                can_fork: forkable.contains(&row.id),
                can_steer: steerable == Some(row.id),
                approvals: pending.remove(&row.id).unwrap_or_default(),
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

pub(crate) async fn events(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    submission_id: Uuid,
    after: i64,
    limit: i64,
) -> Result<Option<Vec<DeepEvent>>, sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.room_id = $2)",
    )
    .bind(submission_id)
    .bind(room_id)
    .fetch_one(&mut **db)
    .await?;
    if !exists {
        return Ok(None);
    }
    let mut events = sqlx::query_as::<_, DeepEvent>(
        "SELECT e.sequence, e.kind, e.payload
         FROM public.deep_events e JOIN public.deep_submissions d ON d.id = e.submission_id
         JOIN public.deep_sessions s ON s.id = d.session_id
         WHERE d.id = $1 AND s.room_id = $2 AND e.sequence > $3::bigint
         ORDER BY e.sequence LIMIT $4",
    )
    .bind(submission_id)
    .bind(room_id)
    .bind(after)
    .bind(limit)
    .fetch_all(&mut **db)
    .await?;
    for event in &mut events {
        if event.kind == "failure" {
            event.payload = json!(Failure::from_event(Some(std::mem::take(
                &mut event.payload
            ))));
        }
    }
    Ok(Some(events))
}

#[derive(FromRow)]
struct StopTarget {
    state: String,
    current: bool,
    native_text: bool,
    has_reply: bool,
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
        "SELECT d.state,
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
            Ok(true) => Ok(Stop::Accepted),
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
    sqlx::query(
        "UPDATE public.deep_submissions
         SET state = $2, stop_requested = $3,
             lease_until = CASE WHEN $2 = 'running' THEN lease_until END,
             lease_token = CASE WHEN $2 = 'running' THEN lease_token END,
             inference_admission = CASE WHEN state='queued' THEN NULL ELSE inference_admission END
         WHERE id = $1",
    )
    .bind(submission_id)
    .bind(state)
    .bind(stopped)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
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
