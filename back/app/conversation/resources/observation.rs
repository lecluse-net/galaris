//! A sealed round may include protected rows from other domains. Check their
//! original links without exporting messages, traces or live timings again.
use super::*;
use crate::app::inference;
use serde::{Deserialize, Serialize};

const DENIED: InferenceError = InferenceError::Forbidden;
type Result<T> = std::result::Result<T, InferenceError>;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Observation {
    round: Uuid,
    session: Option<Uuid>,
    agent: i32,
    messages: Vec<Uuid>,
    links: Vec<Uuid>,
    amendments: Vec<Uuid>,
    processes: Vec<Uuid>,
    calls: Vec<Uuid>,
}

fn uuid(value: &Value) -> Result<Uuid> {
    value.as_str().and_then(|id| id.parse().ok()).ok_or(DENIED)
}

fn ids(value: &Value) -> Result<Vec<Uuid>> {
    value
        .as_array()
        .ok_or(DENIED)?
        .iter()
        .map(|row| uuid(&row["id"]))
        .collect()
}

impl Observation {
    fn from_body(body: &Value, voice_turn: bool) -> Result<Self> {
        let (round, session) = if voice_turn {
            (
                uuid(&body["turn"]["id"])?,
                Some(uuid(&body["session"]["id"])?),
            )
        } else {
            let item = &body["round"];
            (
                uuid(&item["id"])?,
                serde_json::from_value(item["voice_session_id"].clone()).map_err(|_| DENIED)?,
            )
        };
        let linked = |field: &str| {
            if voice_turn {
                Ok(Vec::new())
            } else {
                ids(&body[field])
            }
        };
        Ok(Self {
            round,
            session,
            agent: serde_json::from_value(body["agent"]["id"].clone()).map_err(|_| DENIED)?,
            messages: linked("messages")?,
            links: linked("work_links")?,
            amendments: linked("work_amendments")?,
            processes: linked("process_links")?,
            calls: ids(&body["llm_calls"])?,
        })
    }

    pub(crate) fn file(body: &Value) -> Result<Option<Self>> {
        let references = Self::from_body(body, false)?;
        Ok((!references.messages.is_empty()
            || !references.links.is_empty()
            || !references.amendments.is_empty()
            || !references.processes.is_empty()
            || !references.calls.is_empty())
        .then_some(references))
    }

    pub(crate) async fn authorize_file(&self, tx: &mut Tx<'_>, agent: i32) -> Result<()> {
        let owners = resource_owners(tx, agent, "service").await?;
        self.authorize(tx, None, owners.as_deref()).await
    }

    pub(crate) async fn authorize_inspection(
        tx: &mut Tx<'_>,
        owner: Option<i32>,
        members: Option<&[i32]>,
        round: Uuid,
        voice: bool,
        content: &Value,
    ) -> Result<()> {
        let body: Value =
            serde_json::from_str(content.as_str().ok_or(DENIED)?).map_err(|_| DENIED)?;
        let references = Self::from_body(&body, voice)?;
        if references.round != round || references.session.is_some() != voice {
            return Err(DENIED);
        }
        references.authorize(tx, owner, members).await
    }

    async fn authorize(
        &self,
        tx: &mut Tx<'_>,
        owner: Option<i32>,
        members: Option<&[i32]>,
    ) -> Result<()> {
        if members.is_some_and(|ids| !ids.contains(&self.agent)) {
            return Err(DENIED);
        }
        let (room, connection) = sqlx::query_as::<_, (Uuid, i32)>(concat!(
            "SELECT r.room_id,c.id ",
            include_str!("../resource_scope.sql"),
            " AND r.id=$3 AND ($4::integer IS NULL OR a.user_id=$4)
              AND r.voice_session_id IS NOT DISTINCT FROM $5
              FOR SHARE OF r,m,c,a"
        ))
        .bind([self.agent].as_slice())
        .bind(self.session.is_some())
        .bind(self.round)
        .bind(owner)
        .bind(self.session)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(DENIED)?;
        if !self.messages.is_empty() {
            let rows = sqlx::query_scalar::<_, Uuid>(
                "SELECT m.id FROM public.conversation_round_messages l
                   JOIN public.messenger_messages m ON m.id=l.message_id
                   WHERE l.round_id=$1 AND m.messenger_room_id=$2 AND m.connection_id=$3
                     AND m.deleted_at IS NULL AND m.id=ANY($4) ORDER BY m.id FOR SHARE OF l,m",
            )
            .bind(self.round)
            .bind(room)
            .bind(connection)
            .bind(&self.messages)
            .fetch_all(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
            if rows.len() != self.messages.len() {
                return Err(DENIED);
            }
        }
        for (requested, query) in [
            (
                &self.links,
                "SELECT l.id FROM public.conversation_work_links l
               JOIN public.work w ON w.id=l.work_id
               WHERE l.round_id=$1 AND w.agent_id=$2 AND w.deleted_at IS NULL
                 AND l.id=ANY($3) ORDER BY l.id FOR SHARE OF l,w",
            ),
            (
                &self.amendments,
                "SELECT l.id FROM public.work_amendments l
               JOIN public.work w ON w.id=l.work_id
               WHERE l.source_id IN ('text:'||$1::uuid::text,'conversation_round:'||$1::uuid::text)
                 AND w.agent_id=$2 AND w.deleted_at IS NULL
                 AND l.id=ANY($3) ORDER BY l.id FOR SHARE OF l,w",
            ),
            (
                &self.processes,
                "SELECT l.id FROM public.conversation_process_links l
               JOIN public.process_runs p ON p.id=l.process_run_id
               WHERE l.round_id=$1 AND p.launcher_agent_id=$2 AND p.deleted_at IS NULL
                 AND l.id=ANY($3) ORDER BY l.id FOR SHARE OF l,p",
            ),
        ] {
            if requested.is_empty() {
                continue;
            }
            let rows = sqlx::query_scalar::<_, Uuid>(query)
                .bind(self.round)
                .bind(self.agent)
                .bind(requested)
                .fetch_all(&mut **tx)
                .await
                .map_err(|_| InferenceError::Storage)?;
            if rows.len() != requested.len() {
                return Err(DENIED);
            }
        }
        inference::inspection::authorize_round_calls(
            tx,
            owner,
            self.agent,
            self.round,
            self.session,
            &self.calls,
        )
        .await
    }
}
