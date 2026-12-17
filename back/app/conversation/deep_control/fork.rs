//! Fork a native Claude Deep conversation using its canonical visible text.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        code::checkout::{self, CheckoutError},
        messenger::{native_fork, native_input::Target},
    },
    core::params::crypto::Encryption,
};
use native_fork::NON_TEXT_CONTENT;

use crate::app::conversation::{
    deep_checkout::CheckoutBinding,
    deep_text_admission::{native_target, set_enabled},
    execution::claude_history::{TextFork, seed_text_fork},
};

type Tx<'a> = Transaction<'a, Postgres>;

/// Python owns POST /fork during coexistence and can restore the full
/// checkpoint. The standalone text replay checks below remain stricter.
pub(crate) async fn coexist_forkable_replies(
    db: &mut Tx<'_>,
    room_id: Uuid,
    requester: i32,
    candidates: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT d.id FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id=d.session_id
         WHERE s.room_id=$1 AND s.requester_user_id=$2 AND s.driver_code='claude_embedded'
           AND d.id=ANY($3) AND d.state='completed' AND d.response_message_id IS NOT NULL",
    )
    .bind(room_id)
    .bind(requester)
    .bind(candidates)
    .fetch_all(&mut **db)
    .await
    .map(|ids| ids.into_iter().collect())
}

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
    CheckoutUnavailable,
    HistoryStorage,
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
    workspace_bound: bool,
    workspace_id: Option<Uuid>,
    incompatible: bool,
}

impl Source {
    fn text_checkout(&self) -> Result<Option<CheckoutBinding>, ForkError> {
        let binding = CheckoutBinding::read(
            &self.target,
            self.agent_id,
            self.workspace_bound,
            self.workspace_id,
        )
        .map_err(|_| ForkError::Forbidden)?;
        let native = match &binding {
            Some(checkout) => checkout.target(self.agent_id),
            None => native_target(self.agent_id, "claude_embedded"),
        };
        if self.incompatible || self.target != native {
            return Err(ForkError::Unsupported);
        }
        Ok(binding)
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
    s.workspace_bound, s.workspace_id,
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
         AND a.agent_driver IN ('internal','claude_embedded')
         AND NOT EXISTS (
             SELECT FROM (
                 SELECT {EFFECTS} OR EXISTS (
                     SELECT FROM public.messenger_messages message
                     WHERE message.id IN (prior.message_id, prior.response_message_id)
                       AND ({NON_TEXT_CONTENT})
                 ) AS unsupported
                 FROM public.deep_submissions prior
                 JOIN public.messenger_messages input ON input.id = prior.message_id
                 LEFT JOIN public.messenger_messages answer ON answer.id = prior.response_message_id
                 WHERE prior.session_id = s.id
                   AND prior.state IN ('completed','failed','interrupted','cancelled','steered')
                   AND coalesce(answer.journal_position,input.journal_position) <= reply.journal_position
                 ORDER BY coalesce(answer.journal_position,input.journal_position) DESC, prior.id DESC LIMIT $4
             ) prefix WHERE unsupported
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
        .filter(|source| source.text_checkout().is_ok())
        .map(|source| source.id)
        .collect())
}

/// Fork through the selected reply. A witnessed tool-free transcript may seed a
/// distinct SDK session. Inferences and effect receipts are never copied.
pub(crate) async fn fork_text(
    db: &mut Tx<'_>,
    target: &Target,
    submission_id: Uuid,
    role: Option<i32>,
    encryption: Option<&Encryption>,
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
    if !matches!(selected.current_driver.as_str(), "internal" | "claude_embedded") {
        return Err(ForkError::Forbidden);
    }
    let checkout = if let Some(binding) = selected.text_checkout()? {
        if binding.role != role {
            return Err(ForkError::Forbidden);
        }
        let scope = binding.scope(target.room_id, target.agent_id, target.requester);
        let encryption = encryption.ok_or(ForkError::CheckoutUnavailable)?;
        Some(
            checkout::authorize_fork(db, scope, &binding.fence, encryption)
                .await
                .map_err(|error| match error {
                    CheckoutError::Forbidden | CheckoutError::Changed => ForkError::Forbidden,
                    CheckoutError::Unavailable => ForkError::CheckoutUnavailable,
                    CheckoutError::Storage => ForkError::HistoryStorage,
                })?,
        )
    } else {
        None
    };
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
    if let Some(checkout) = checkout {
        checkout.link(db, room.room_id).await?;
    }
    let session_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.deep_sessions
             (id, room_id, agent_id, requester_user_id, driver_code, target, workspace_bound, workspace_id)
         VALUES ($1,$2,$3,$4,'claude_embedded',$5,$6,$7)",
    )
    .bind(session_id)
    .bind(room.room_id)
    .bind(target.agent_id)
    .bind(target.requester)
    .bind(selected.target)
    .bind(selected.workspace_bound)
    .bind(selected.workspace_id)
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
    if let Some(encryption) = encryption {
        seed_text_fork(db, encryption, TextFork {
            source_session: selected.session_id,
            source_submission: submission_id,
            cutoff: selected.position,
            completed_copies: prior.iter().filter(|turn| turn.state == "completed").count() as i64,
            branch_session: session_id,
            branch_submission: submissions[&submission_id],
            agent_id: target.agent_id,
            requester_id: target.requester,
        }).await.map_err(|_| ForkError::HistoryStorage)?;
    }
    Ok(room.room_id)
}
