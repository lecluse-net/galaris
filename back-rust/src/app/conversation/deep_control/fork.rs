//! Fork a native Claude Deep conversation using its canonical visible text.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::app::messenger::{native_fork, native_input::Target};

use crate::app::conversation::deep_text_admission::{native_target, set_enabled};

type Tx<'a> = Transaction<'a, Postgres>;

const SOURCES: &str = "
    FROM public.deep_submissions d
    JOIN public.deep_sessions s ON s.id = d.session_id
    JOIN public.messenger_rooms r ON r.id = s.room_id AND r.deleted_at IS NULL
    JOIN public.connections c ON c.id = r.connection_id AND c.agent_id = s.agent_id AND c.active
    JOIN public.agents a ON a.id = s.agent_id AND a.deleted_at IS NULL
    JOIN public.messenger_messages reply ON reply.id = d.response_message_id
         AND reply.messenger_room_id = s.room_id AND reply.connection_id = r.connection_id
         AND reply.platform = 'internal' AND reply.direction = 'outbound'
         AND reply.status IN ('accepted','sent') AND reply.deleted_at IS NULL
         AND reply.metadata->>'deep_session' = s.id::text
         AND reply.metadata->>'deep_submission' = d.id::text
    WHERE s.room_id = $1 AND s.requester_user_id = $2 AND s.driver_code = 'claude_embedded'
      AND d.state = 'completed' AND d.id = ANY($3)";

const PRIOR: &str = "
    FROM public.deep_submissions prior
    JOIN public.messenger_messages input ON input.id = prior.message_id
    LEFT JOIN public.messenger_messages answer ON answer.id = prior.response_message_id
    WHERE prior.session_id = $1 AND prior.state IN ('completed','failed','interrupted','cancelled','steered')
      AND coalesce(answer.journal_position, input.journal_position) <= $2
    ORDER BY coalesce(answer.journal_position, input.journal_position) DESC, prior.id DESC LIMIT $3";

const EFFECTS: &str = "(prior.encrypted_checkpoint IS NOT NULL
    OR coalesce(prior.inference_admission->>'tool_calls_used', '0') <> '0')";

#[derive(Debug)]
pub(crate) enum ForkError {
    NotFound,
    Forbidden,
    Unsupported,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for ForkError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<native_fork::ForkError> for ForkError {
    fn from(error: native_fork::ForkError) -> Self {
        match error {
            native_fork::ForkError::HistoryUnavailable => Self::NotFound,
            native_fork::ForkError::Storage(error) => Self::Storage(error),
        }
    }
}

#[derive(FromRow)]
struct Source {
    id: Uuid,
    session_id: Uuid,
    agent_id: i32,
    current_driver: String,
    target: Value,
    position: i64,
    workspace: bool,
    incompatible: bool,
}

impl Source {
    fn is_native_text(&self) -> bool {
        !self.workspace
            && !self.incompatible
            && self.target == native_target(self.agent_id, "claude_embedded")
    }
}

#[derive(FromRow)]
struct Prior {
    id: Uuid,
    message_id: Uuid,
    response_message_id: Option<Uuid>,
    redirects_submission_id: Option<Uuid>,
    state: String,
    created_at: DateTime<Utc>,
    effects: bool,
}

const SOURCE_FIELDS: &str = "d.id, s.id AS session_id, s.agent_id,
    a.agent_driver AS current_driver, s.target, reply.journal_position AS position,
    s.workspace_bound OR s.workspace_id IS NOT NULL AS workspace,
    s.native_session IS NOT NULL OR s.fork_pending OR s.fork_native_source IS NOT NULL
      OR s.inference_credential IS NOT NULL OR s.control_credential IS NOT NULL AS incompatible";

/// Advertise only native text fork points available to this room viewer.
/// The write operation revalidates the selected journal and current scope.
pub(crate) async fn forkable_replies(
    db: &mut Tx<'_>,
    room_id: Uuid,
    requester: i32,
    candidates: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if candidates.is_empty() {
        return Ok(HashSet::new());
    }
    let rows = sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_FIELDS} {SOURCES}
         AND a.agent_driver = 'claude_embedded'
         AND NOT EXISTS (
             SELECT FROM (
                 SELECT {EFFECTS} AS has_effects
                 FROM public.deep_submissions prior
                 JOIN public.messenger_messages input ON input.id = prior.message_id
                 LEFT JOIN public.messenger_messages answer ON answer.id = prior.response_message_id
                 WHERE prior.session_id = s.id
                   AND prior.state IN ('completed','failed','interrupted','cancelled','steered')
                   AND coalesce(answer.journal_position,input.journal_position) <= reply.journal_position
                 ORDER BY coalesce(answer.journal_position,input.journal_position) DESC, prior.id DESC LIMIT $4
             ) prefix WHERE has_effects
         )",
    ))
    .bind(room_id)
    .bind(requester)
    .bind(candidates)
    .bind(super::HISTORY_LIMIT)
    .fetch_all(&mut **db)
    .await?;
    Ok(rows
        .into_iter()
        .filter(Source::is_native_text)
        .map(|source| source.id)
        .collect())
}

/// Fork the transcript through the selected reply, leaving encrypted provider
/// sessions, inferences and tool receipts under the original execution.
pub(crate) async fn fork_text(
    db: &mut Tx<'_>,
    target: &Target,
    submission_id: Uuid,
) -> Result<Uuid, ForkError> {
    let selected = sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_FIELDS} {SOURCES} FOR SHARE OF d,s,a,reply",
    ))
    .bind(target.room_id)
    .bind(target.requester)
    .bind([submission_id])
    .fetch_optional(&mut **db)
    .await?
    .ok_or(ForkError::NotFound)?;
    if selected.current_driver != "claude_embedded" || selected.workspace {
        return Err(ForkError::Forbidden);
    }
    if !selected.is_native_text() {
        return Err(ForkError::Unsupported);
    }
    let prior = sqlx::query_as::<_, Prior>(&format!(
        "SELECT prior.id, prior.message_id, prior.response_message_id, prior.redirects_submission_id,
                prior.state, prior.created_at,
                {EFFECTS} AS effects {PRIOR} FOR SHARE OF prior,input",
    ))
    .bind(selected.session_id)
    .bind(selected.position)
    .bind(super::HISTORY_LIMIT)
    .fetch_all(&mut **db)
    .await?;
    if !prior.iter().any(|turn| turn.id == submission_id) {
        return Err(ForkError::NotFound);
    }
    if prior.iter().any(|turn| turn.effects) {
        return Err(ForkError::Unsupported);
    }
    let messages: Vec<_> = prior
        .iter()
        .flat_map(|turn| {
            Some(turn.message_id)
                .into_iter()
                .chain(turn.response_message_id)
        })
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let room = native_fork::fork_text(db, target, &messages).await?;
    let session_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target)
         VALUES ($1,$2,$3,$4,'claude_embedded',$5)",
    )
    .bind(session_id)
    .bind(room.room_id)
    .bind(target.agent_id)
    .bind(target.requester)
    .bind(selected.target)
    .execute(&mut **db)
    .await?;
    set_enabled(db, room.room_id, true).await?;
    let submissions: HashMap<_, _> = prior.iter().map(|turn| (turn.id, Uuid::new_v4())).collect();
    for turn in prior.iter().rev() {
        let id = submissions[&turn.id];
        let message = room
            .messages
            .get(&turn.message_id)
            .ok_or(ForkError::NotFound)?;
        let response = turn
            .response_message_id
            .map(|id| room.messages.get(&id).ok_or(ForkError::NotFound))
            .transpose()?;
        sqlx::query(
            "INSERT INTO public.deep_submissions
                (id, session_id, message_id, response_message_id, redirects_submission_id, state, last_sequence, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,0,$7)",
        )
        .bind(id)
        .bind(session_id)
        .bind(message)
        .bind(response)
        .bind(turn.redirects_submission_id.and_then(|source| submissions.get(&source).copied()))
        .bind(&turn.state)
        .bind(turn.created_at)
        .execute(&mut **db)
        .await?;
        if let Some(response) = response {
            sqlx::query(
                "UPDATE public.messenger_messages SET metadata = metadata || jsonb_build_object(
                     'deep_session', $2::uuid, 'deep_submission', $3::uuid)
                 WHERE id = $1 AND messenger_room_id = $4",
            )
            .bind(response)
            .bind(session_id)
            .bind(id)
            .bind(room.room_id)
            .execute(&mut **db)
            .await?;
        }
    }
    Ok(room.room_id)
}
