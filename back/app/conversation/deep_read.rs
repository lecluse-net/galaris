//! Read the canonical, already-published Deep conversation journal.

use std::{collections::BTreeMap, future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_services::authorization_views::pending_context_ids;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

type IncidentEvidence = BTreeMap<String, (String, String)>;
pub type IncidentRead =
    for<'a> fn(
        &'a mut PgConnection,
        &'a [String],
    ) -> Pin<Box<dyn Future<Output = Result<IncidentEvidence, Error>> + Send + 'a>>;

#[derive(Serialize)]
pub struct Room {
    enabled: bool,
    submissions: Vec<Submission>,
}

#[derive(Serialize)]
struct Submission {
    id: String,
    session_id: String,
    message_id: String,
    response_message_id: Option<String>,
    state: String,
    sequence: i32,
    stop_requested: bool,
    has_activity: bool,
    approvals: Vec<String>,
    failure: Option<Failure>,
}

#[derive(Deserialize, Serialize)]
struct Failure {
    code: FailureCode,
    http_status: Option<i32>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum FailureCode {
    Skills,
    SkillsTaskRequired,
    Access,
    Http,
    Configuration,
    Unavailable,
    Protocol,
    Quota,
    Timeout,
    Cancelled,
    EffectUnknown,
    Runtime,
    Unrecorded,
}

#[derive(Serialize)]
pub struct Event {
    sequence: i32,
    kind: String,
    payload: Map<String, Value>,
}

/// Authorization of the room and live dialogue belongs to Chat. No call
/// to a runtime or checkpoint store is necessary to reopen its history.
pub async fn room(
    db: &mut PgConnection,
    room: &str,
    agent: i32,
    viewer: i32,
    read_incidents: IncidentRead,
) -> Result<Room, Error> {
    let enabled =
        query_scalar("SELECT enabled FROM public.deep_room_modes WHERE room_id=$1::text::uuid")
            .bind(room)
            .fetch_optional(&mut *db)
            .await?
            .unwrap_or(false);
    let rows = query(
        "SELECT d.id::text,d.session_id::text,d.message_id::text,d.response_message_id::text,
                d.state,d.last_sequence,d.stop_requested,s.driver_code,
                EXISTS(SELECT 1 FROM public.deep_events e WHERE e.submission_id=d.id AND e.kind='activity') AS has_activity
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
         WHERE s.room_id=$1::text::uuid AND s.agent_id=$2
         ORDER BY d.created_at DESC,d.id DESC LIMIT 50",
    ).bind(room).bind(agent).fetch_all(&mut *db).await?;
    let mut submissions = Vec::with_capacity(rows.len());
    let mut contexts = Vec::with_capacity(rows.len());
    for row in rows.into_iter().rev() {
        let id: String = row.try_get("id")?;
        let session_id: String = row.try_get("session_id")?;
        let state: String = row.try_get("state")?;
        let context = match state.as_str() {
            "running" | "waiting_approval" => {
                // These are the persisted embedded Deep driver families.
                // A historical Rust Deep session existed only when its scoped
                // inference feature was active. Network drivers use the session.
                let context = match row.try_get::<&str, _>("driver_code")? {
                    "claude_embedded" | "rust_task_pilot" => {
                        format!("deep:{session_id}:submission:{id}")
                    }
                    _ => format!("deep:{session_id}"),
                };
                Some(context)
            }
            _ => None,
        };
        contexts.push(context);
        submissions.push(Submission {
            id,
            session_id,
            message_id: row.try_get("message_id")?,
            response_message_id: row.try_get("response_message_id")?,
            state: if state == "waiting_approval" {
                "running".to_owned()
            } else {
                state
            },
            sequence: row.try_get("last_sequence")?,
            stop_requested: row.try_get("stop_requested")?,
            has_activity: row.try_get("has_activity")?,
            approvals: Vec::new(),
            failure: None,
        });
    }
    let keys = contexts
        .iter()
        .filter_map(|context| context.clone())
        .collect::<Vec<_>>();
    let approvals = pending_context_ids(db, viewer, &keys).await?;
    for (submission, context) in submissions.iter_mut().zip(contexts) {
        if let Some(ids) = context.as_ref().and_then(|key| approvals.get(key)) {
            submission.approvals.clone_from(ids);
        }
    }
    failures(db, &mut submissions, read_incidents).await?;
    Ok(Room {
        enabled,
        submissions,
    })
}

fn failure(value: Value) -> Option<Failure> {
    let result: Failure = serde_json::from_value(value).ok()?;
    result
        .http_status
        .is_none_or(|status| (400..=599).contains(&status))
        .then_some(result)
}

fn legacy_failure(error_type: &str, message: &str) -> Failure {
    let none = |code| Failure {
        code,
        http_status: None,
    };
    if error_type == "PermissionError" {
        return none(FailureCode::Access);
    }
    if message.contains("Skill synchronization requires an admitted Task.") {
        return none(FailureCode::SkillsTaskRequired);
    }
    if message.contains("Skill synchronization ")
        || message.contains("Skills changed during synchronization")
    {
        return none(FailureCode::Skills);
    }
    let status = message
        .match_indices("Harness HTTP request failed (")
        .find_map(|(start, prefix)| {
            let tail = &message[start + prefix.len()..];
            if tail.get(3..5) != Some(").") {
                return None;
            }
            let status: i32 = tail.get(..3)?.parse().ok()?;
            (400..=599).contains(&status).then_some(status)
        });
    if let Some(status) = status {
        return Failure {
            code: FailureCode::Http,
            http_status: Some(status),
        };
    }
    none(FailureCode::Runtime)
}

async fn failures(
    db: &mut PgConnection,
    submissions: &mut [Submission],
    read_incidents: IncidentRead,
) -> Result<(), Error> {
    let ids = submissions
        .iter()
        .filter(|item| item.state == "failed")
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(());
    }
    let rows = query(
        "SELECT submission_id::text,payload FROM public.deep_events
         WHERE kind='failure' AND submission_id IN (SELECT unnest($1::text[])::uuid)
         ORDER BY sequence DESC",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    let mut results = BTreeMap::new();
    for row in rows {
        if let Some(value) = failure(row.try_get("payload")?) {
            results
                .entry(row.try_get::<String, _>("submission_id")?)
                .or_insert(value);
        }
    }
    let pending = ids
        .into_iter()
        .filter(|id| !results.contains_key(id))
        .collect::<Vec<_>>();
    let mut evidence = if pending.is_empty() {
        BTreeMap::new()
    } else {
        read_incidents(db, &pending).await?
    };
    for item in submissions.iter_mut().filter(|item| item.state == "failed") {
        item.failure = Some(
            results
                .remove(&item.id)
                .or_else(|| {
                    evidence
                        .remove(&item.id)
                        .map(|(kind, text)| legacy_failure(&kind, &text))
                })
                .unwrap_or(Failure {
                    code: FailureCode::Unrecorded,
                    http_status: None,
                }),
        );
    }
    Ok(())
}

/// Exclusive cursor and bounded page, including historic closed sessions.
/// A run in another room is indistinguishable from a missing run.
pub async fn events(
    db: &mut PgConnection,
    room: &str,
    agent: i32,
    submission: &str,
    after: i64,
    limit: i64,
) -> Result<Option<Vec<Event>>, Error> {
    let exists: bool = query_scalar(
        "SELECT EXISTS(SELECT FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
          WHERE d.id=$1::text::uuid AND s.room_id=$2::text::uuid AND s.agent_id=$3)",
    ).bind(submission).bind(room).bind(agent).fetch_one(&mut *db).await?;
    if !exists {
        return Ok(None);
    }
    query(
        "SELECT sequence,kind,payload FROM public.deep_events
         WHERE submission_id=$1::text::uuid AND sequence>$2::bigint ORDER BY sequence LIMIT $3",
    )
    .bind(submission)
    .bind(after)
    .bind(limit)
    .try_map(|row| {
        let kind: String = row.try_get("kind")?;
        let payload: Value = row.try_get("payload")?;
        let payload = if kind == "failure" {
            // Same bounded schema as the room diagnostic. Never replay a
            // malformed legacy failure event as free-form error/secret text.
            serde_json::to_value(failure(payload).unwrap_or(Failure {
                code: FailureCode::Unrecorded,
                http_status: None,
            }))
            .map_err(|_| Error::Protocol("invalid Deep failure projection".into()))?
        } else {
            payload
        };
        let Value::Object(payload) = payload else {
            return Err(Error::Protocol("invalid Deep activity payload".into()));
        };
        Ok(Event {
            sequence: row.try_get("sequence")?,
            kind,
            payload,
        })
    })
    .fetch_all(&mut *db)
    .await
    .map(Some)
}
