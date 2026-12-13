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

use crate::{app::llm::voice_turn_calls, core::http::ApiError};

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

#[derive(Serialize, FromRow)]
struct Agent {
    id: i32,
    code: String,
    first_name: String,
    last_name: String,
    job_title: Option<String>,
    personality: Option<String>,
    job_description: Option<String>,
    driver: String,
}

pub(super) struct Dataset {
    turn: TurnDetail,
    session: Session,
    agent: Option<Agent>,
}

pub(super) async fn prepare(
    db: &mut PgConnection,
    turn: TurnDetail,
) -> Result<Option<Dataset>, sqlx::Error> {
    let session = sqlx::query_as(
        "SELECT id, revision, messenger_room_id, status, next_sequence, error, started_at, finished_at
         FROM public.voice_sessions WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(turn.session_id)
    .fetch_optional(&mut *db)
    .await?;
    let Some(session) = session else {
        return Ok(None);
    };
    let agent = sqlx::query_as(
        "SELECT id, code, first_name, last_name, job_title, personality, job_description, agent_driver AS driver
         FROM public.agents WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(turn.agent_id)
    .fetch_optional(db)
    .await?;
    Ok(Some(Dataset {
        turn,
        session,
        agent,
    }))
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
        serde_json::to_writer(&mut output, &self.session)?;
        output.extend_from_slice(b",\"agent\":");
        serde_json::to_writer(&mut output, &self.agent)?;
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
    if data.agent.is_none() {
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
