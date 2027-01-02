//! Private one-shot inference for one claimed terminal Work. The automation
//! lease, eligible source, owner and model must still agree at physical send.
use super::{Draft, InferenceError, Tx, Uuid, Value, capture, enqueue, json, summary, worker};
use crate::{
    app::inference::submission::submit_owned_in,
    app::inference::{
        store::{Claim, InferenceAuthority, InferenceState, InferenceStore},
        worker as inference,
    },
    core::{
        crypto::Encryption,
        util::redact_secrets,
    },
};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

pub(crate) const SOURCE: &str = "memory_work_capture";
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;
const INVALID: InferenceError = InferenceError::InvalidOutput("Invalid conversation summary.");

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    job: Uuid,
    locked_at: DateTime<Utc>,
    work: Uuid,
    agent: i32,
}

struct Input {
    authority: InferenceAuthority,
    request: Value,
}

fn transcript(payload: &Value) -> Result<(String, &'static str), InferenceError> {
    let (language, request, outcome) = match payload["language"].as_str() {
        Some("fr") => ("fr", "Demande utilisateur", "Résultat"),
        Some("zh") => ("zh", "User request", "Outcome"),
        Some("en") => ("en", "User request", "Outcome"),
        _ => return Err(DENIED),
    };
    let clean = |key: &str| redact_secrets(payload[key].as_str()?.trim());
    let objective = clean("objective").ok_or(DENIED)?;
    let answer = clean("answer").ok_or(DENIED)?;
    Ok((
        format!("{request}:\n{objective}\n\n{outcome}:\n{answer}"),
        language,
    ))
}

impl Origin {
    fn id(&self) -> Uuid {
        Uuid::new_v5(
            &self.job,
            format!("memory-capture:{}", self.locked_at.timestamp_micros()).as_bytes(),
        )
    }

    async fn input(
        &self,
        tx: &mut Tx<'_>,
        expected: Option<&Value>,
    ) -> Result<Input, InferenceError> {
        // Follow the acquisition worker's lock order before checking a job.
        sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
            .bind(self.agent)
            .execute(&mut **tx)
            .await
            .map_err(|_| STORAGE)?;
        let job = sqlx::query_scalar::<_, Value>(
            "SELECT payload FROM public.memory_automation_jobs
            WHERE id=$1 AND status='running' AND locked_at=$2 AND kind='work_capture'
            AND idempotency_key=$3 AND NOT (payload ? 'atomic_facts') FOR SHARE",
        )
        .bind(self.job)
        .bind(self.locked_at)
        .bind(format!("work_capture:{}", self.work))
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
        let payload = enqueue::eligible(tx, self.work)
            .await
            .map_err(|_| STORAGE)?
            .ok_or(DENIED)?;
        if payload["agent_id"] != self.agent
            || capture::clean(&job).as_ref() != Some(&payload)
            || expected.is_some_and(|v| capture::clean(v).as_ref() != Some(&payload))
        {
            return Err(DENIED);
        }
        let owner = worker::owner(tx, self.agent)
            .await
            .map_err(|_| STORAGE)?
            .ok_or(DENIED)?;
        let (prompt, language) = transcript(&payload)?;
        let subjects = summary::subjects(tx, self.agent, &prompt).await?;
        let request = crate::app::memory::execution_port::memory_summary_request(
            tx,
            self.agent,
            self.id(),
            &prompt,
            language,
            &subjects,
            vec![json!(self), payload],
        )
        .await?;
        let authority = InferenceAuthority {
            requester_user_id: Some(owner),
            source_kind: Some(SOURCE.into()),
            source_id: Some(self.work.to_string()),
            origin_claim: Some(json!(self)),
            manual_driver: true,
            ..Default::default()
        };
        Ok(Input {
            authority,
            request,
        })
    }
}

pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    claim: &Claim,
) -> Result<(i32, Uuid), InferenceError> {
    let origin: Origin =
        serde_json::from_value(claim.authority.origin_claim.clone().ok_or(DENIED)?)
            .map_err(|_| DENIED)?;
    if claim.lease.inference_id != origin.id() {
        return Err(DENIED);
    }
    let input = origin.input(tx, None).await?;
    if claim.authority != input.authority
        || !crate::app::memory::execution_port::matches_memory_summary_input(&claim.request, &input.request)
    {
        return Err(DENIED);
    }
    Ok((origin.agent, origin.work))
}

fn facts(output: &Value, agent: i32) -> Result<Vec<Value>, InferenceError> {
    let facts = output["facts"].as_array().ok_or(INVALID)?;
    // Contact suggestions in the prompt are hints. Actual access to each
    // reference is checked in the transaction that creates the links.
    let parsed = facts
        .iter()
        .filter(|item| Draft::parse(&json!({"fact": item}), agent).is_ok())
        .cloned()
        .collect::<Vec<_>>();
    if !facts.is_empty() && parsed.is_empty() {
        return Err(INVALID);
    }
    if parsed.len() != facts.len() {
        tracing::warn!(
            skipped = facts.len() - parsed.len(),
            "Invalid Memory facts omitted"
        );
    }
    Ok(parsed)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn summarize(
    pool: &PgPool,
    key: Option<&Encryption>,
    work: Uuid,
    agent: i32,
    payload: &Value,
    shutdown: &CancellationToken,
    job: Uuid,
    locked_at: DateTime<Utc>,
    requester: i32,
) -> Result<Vec<Value>, InferenceError> {
    if shutdown.is_cancelled() {
        return Err(InferenceError::Cancelled);
    }
    let origin = Origin {
        job,
        locked_at,
        work,
        agent,
    };
    let id = origin.id();
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
    let input = origin.input(&mut tx, Some(payload)).await?;
    if input.authority.requester_user_id != Some(requester) {
        return Err(DENIED);
    }
    submit_owned_in(&store, &mut tx, id, &input.request, &input.authority, false)
        .await
        .map_err(|_| STORAGE)?;
    tx.commit().await.map_err(|_| STORAGE)?;
    Box::pin(inference::execute(id, &store, pool, key, shutdown))
        .await
        .map_err(|_| STORAGE)?;
    if shutdown.is_cancelled() {
        return Err(InferenceError::Cancelled);
    }
    let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
    let (stored, owner, state, result) = store
        .terminal_in(&mut tx, id)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(InferenceError::Unavailable(
            "Conversation summary is incomplete.",
        ))?;
    if state != InferenceState::Completed || !result.success {
        return Err(InferenceError::Unavailable("Conversation summary failed."));
    }
    let live = origin.input(&mut tx, Some(payload)).await?;
    if live.authority != owner || !crate::app::memory::execution_port::matches_memory_summary_input(&stored, &live.request) {
        return Err(DENIED);
    }
    let parsed = facts(
        result.structured_output.as_ref().ok_or(INVALID)?,
        agent,
    )?;
    tx.commit().await.map_err(|_| STORAGE)?;
    Ok(parsed)
}

#[cfg(test)]
#[path = "../tests/acquisition/extraction/mod.rs"]
mod tests;
