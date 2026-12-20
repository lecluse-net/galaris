use std::io;

use axum::{
    body::{Body, Bytes},
    http::header,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use futures_util::{Stream, TryStreamExt, pin_mut};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{harness::contracts::InferenceError, llm::voice_turn_calls},
    core::http::ApiError,
};

use super::read::TurnDetail;

#[derive(Serialize, FromRow)]
struct Session {
    id: Uuid,
    revision: i32,
    messenger_room_id: Uuid,
    status: String,
    next_sequence: i32,
    error: Option<String>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Context {
    #[sqlx(flatten)]
    session: Session,
    agent: Option<serde_json::Value>,
}

pub(super) struct Dataset {
    turn: TurnDetail,
    context: Context,
}

pub(super) async fn prepare(
    db: &mut PgConnection,
    turn: TurnDetail,
) -> Result<Option<Dataset>, sqlx::Error> {
    // Keep an explicit list of exportable fields. An archived agent has no
    // profile, but its recorded session remains readable to a global manager.
    let context = sqlx::query_as(
        "SELECT s.id, s.revision, s.messenger_room_id, s.status, s.next_sequence, s.error,
                s.started_at, s.finished_at,
                (SELECT jsonb_build_object(
                    'id', id, 'code', code, 'first_name', first_name, 'last_name', last_name,
                    'job_title', job_title, 'personality', personality,
                    'job_description', job_description, 'driver', agent_driver)
                 FROM public.agents WHERE id=$2 AND deleted_at IS NULL) AS agent
         FROM public.voice_sessions s WHERE s.id=$1 AND s.deleted_at IS NULL",
    )
    .bind(turn.session_id)
    .bind(turn.agent_id)
    .fetch_optional(db)
    .await?;
    Ok(context.map(|context| Dataset { turn, context }))
}

impl Dataset {
    pub(super) fn response(
        self,
        tx: Transaction<'static, Postgres>,
        id: Uuid,
    ) -> Result<Response, ApiError> {
        let session = self.turn.session_id;
        let agent = self.turn.agent_id;
        let prefix = self.prefix().map_err(|_| ApiError::internal())?;
        Ok((
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Body::from_stream(dataset_bytes(tx, prefix, id, session, agent)),
        )
            .into_response())
    }

    fn prefix(self) -> Result<Bytes, serde_json::Error> {
        let mut output = b"{\"turn\":".to_vec();
        serde_json::to_writer(&mut output, &self.turn)?;
        output.extend_from_slice(b",\"session\":");
        serde_json::to_writer(&mut output, &self.context.session)?;
        output.extend_from_slice(b",\"agent\":");
        serde_json::to_writer(&mut output, &self.context.agent)?;
        output.extend_from_slice(b",\"llm_calls\":[");
        Ok(Bytes::from(output))
    }
}

fn dataset_bytes(
    mut tx: Transaction<'static, Postgres>,
    prefix: Bytes,
    turn: Uuid,
    session: Uuid,
    agent: i32,
) -> impl Stream<Item = Result<Bytes, io::Error>> {
    async_stream::try_stream! {
        yield prefix;
        {
            let calls = voice_turn_calls(&mut tx, turn, session, agent);
            pin_mut!(calls);
            let mut first = true;
            while let Some(call) = calls.try_next().await.map_err(interrupted)? {
                let mut line = if first { Vec::new() } else { vec![b','] };
                first = false;
                serde_json::to_writer(&mut line, &call).map_err(interrupted)?;
                yield Bytes::from(line);
            }
        }
        tx.commit().await.map_err(interrupted)?;
        yield Bytes::from_static(b"]}");
    }
}

fn interrupted(_error: impl std::error::Error) -> io::Error {
    // Neither trace contents nor database details belong in response errors.
    tracing::warn!("Voice dataset stream was interrupted");
    io::Error::other("Voice dataset stream was interrupted")
}

/// When the caller is about to persist an inspection, pin the same existing
/// session, source room and manager through the caller's commit. Read the
/// export in fresh statements after a possible lock wait.
pub(crate) async fn inspect_locked_turn(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<String, InferenceError> {
    sqlx::query(
        "SELECT t.id FROM public.conversation_rounds t
         JOIN public.voice_sessions s ON s.id=t.voice_session_id AND s.deleted_at IS NULL
         JOIN public.messenger_rooms r ON r.id=s.messenger_room_id AND r.id=t.room_id
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE t.id=$1 AND ($2::integer IS NULL OR a.user_id=$2)
         FOR SHARE OF t,s,r,c,a",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    inspect_turn(db, owner, None, id).await
}

/// Share the history export's filters. A one-action receipt must fit in the
/// approval ledger, so never return a truncated set of correlated calls.
pub(crate) async fn inspect_turn(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    id: Uuid,
) -> Result<String, crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError as Error;
    let turn = super::read::turn(db, owner, id)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Forbidden)?;
    let agent = turn.agent_id;
    let session = turn.session_id;
    if members.is_some_and(|ids| !ids.contains(&agent)) {
        return Err(Error::Forbidden);
    }
    let data = prepare(db, turn)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Forbidden)?;
    if data.context.agent.is_none() {
        return Err(Error::Forbidden);
    }
    let mut bytes = data.prefix().map_err(|_| Error::Storage)?.to_vec();
    let calls = voice_turn_calls(db, id, session, agent);
    pin_mut!(calls);
    let mut first = true;
    while let Some(call) = calls.try_next().await.map_err(|_| Error::Storage)? {
        if !first {
            bytes.push(b',');
        }
        first = false;
        serde_json::to_writer(&mut bytes, &call).map_err(|_| Error::Storage)?;
        if bytes.len() > 1_000_000 {
            return Err(Error::Forbidden);
        }
    }
    bytes.extend_from_slice(b"]}");
    if bytes.len() > 1_000_000 {
        return Err(Error::Forbidden);
    }
    String::from_utf8(bytes).map_err(|_| Error::Storage)
}
