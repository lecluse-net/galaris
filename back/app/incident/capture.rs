use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::sanitizer;

#[derive(Clone, Copy, Default)]
pub(crate) enum Kind {
    #[default]
    Llm,
    Tool,
}

impl Kind {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Llm => "llm",
            Self::Tool => "tool",
        }
    }
}

pub(crate) struct FailureEvent<'a> {
    pub idempotency_key: &'a str,
    pub kind: Kind,
    pub occurred_at: DateTime<Utc>,
    pub category: Option<&'a str>,
    pub phase: &'a str,
    pub severity: &'a str,
    pub error_type: &'a str,
    pub error_code: Option<&'a str>,
    pub error_message: &'a str,
    pub retryable: Option<bool>,
    pub attempt_number: Option<i32>,
    pub retry_limit: Option<i32>,
    pub will_retry: Option<bool>,
    pub work_id: Option<Uuid>,
    pub work_attempt_id: Option<Uuid>,
    pub llm_call_id: Option<Uuid>,
    pub conversation_round_id: Option<Uuid>,
    pub process_run_id: Option<Uuid>,
    pub agent_id: Option<i32>,
    pub run_uuid: Option<Uuid>,
    pub causal_incident_id: Option<Uuid>,
    pub driver_code: Option<&'a str>,
    pub provider_code: Option<&'a str>,
    pub model_code: Option<&'a str>,
    pub tool_name: Option<&'a str>,
    pub tool_call_external_id: Option<&'a str>,
    pub trace: Map<String, Value>,
}

impl Default for FailureEvent<'_> {
    fn default() -> Self {
        Self {
            idempotency_key: "",
            kind: Kind::default(),
            occurred_at: Utc::now(),
            category: None,
            phase: "execution",
            severity: "error",
            error_type: "Error",
            error_code: None,
            error_message: "",
            retryable: None,
            attempt_number: None,
            retry_limit: None,
            will_retry: None,
            work_id: None,
            work_attempt_id: None,
            llm_call_id: None,
            conversation_round_id: None,
            process_run_id: None,
            agent_id: None,
            run_uuid: None,
            causal_incident_id: None,
            driver_code: None,
            provider_code: None,
            model_code: None,
            tool_name: None,
            tool_call_external_id: None,
            trace: Map::new(),
        }
    }
}

/// Persist one observation within the owner's transaction. The originating call
/// and its journal event can then share durable identities without a second run.
pub(crate) async fn record(
    db: &mut PgConnection,
    event: FailureEvent<'_>,
) -> Result<Uuid, sqlx::Error> {
    if event.idempotency_key.is_empty()
        || event.idempotency_key.contains('\0')
        || event.idempotency_key.chars().take(301).count() > 300
        || event.attempt_number.is_some_and(|attempt| attempt < 1)
        || event.retry_limit.is_some_and(|limit| limit < 0)
    {
        return Err(sqlx::Error::Protocol(
            "invalid incident event identity or counters".into(),
        ));
    }
    // Every capture takes its pattern-table lock before touching any journal row.
    // See the purge lock in read.rs; concurrent captures remain compatible.
    sqlx::query("LOCK TABLE public.failure_patterns IN ROW EXCLUSIVE MODE")
        .execute(&mut *db)
        .await?;
    let terminal = event
        .run_uuid
        .filter(|_| event.phase == "agent_run")
        .map(|run| format!("agent-run:{run}:terminal"));
    lock_key(db, terminal.as_deref().unwrap_or(event.idempotency_key)).await?;

    let mut existing = incident_id(db, event.idempotency_key).await?;
    if existing.is_none()
        && let (Some(key), Some(attempt)) = (&terminal, event.work_attempt_id)
    {
        existing = sqlx::query_scalar(
            "SELECT id FROM public.failure_incidents WHERE idempotency_key=$1 AND work_attempt_id=$2",
        )
        .bind(key).bind(attempt).fetch_optional(&mut *db).await?;
    }
    if existing.is_none()
        && event.idempotency_key.starts_with("native-tool:")
        && let (Some(run), Some(call)) = (event.run_uuid, event.tool_call_external_id)
        && !call.is_empty()
    {
        let legacy = format!("tool-call:{run}:{call}");
        lock_key(db, &legacy).await?;
        existing = incident_id(db, &legacy).await?;
    }
    if let Some(id) = existing {
        enrich(db, id, event).await?;
        return Ok(id);
    }

    let category = limited(&sanitizer::category(&event), 60);
    let message = limited(event.error_message, 200_000);
    let fingerprint = sanitizer::fingerprint(&event, &category, &message);
    let pattern_id: Uuid = sqlx::query_scalar(
        "INSERT INTO public.failure_patterns
           (id,fingerprint,fingerprint_version,kind,category,title,first_seen_at,last_seen_at)
         VALUES ($1,$2,2,$3,$4,$5,$6,$6)
         ON CONFLICT (fingerprint) DO UPDATE SET
           occurrence_count=failure_patterns.occurrence_count+1,
           last_seen_at=GREATEST(failure_patterns.last_seen_at,excluded.last_seen_at),
           status=CASE WHEN failure_patterns.status='resolved' THEN 'regression'
                       ELSE failure_patterns.status END,
           resolved_at=CASE WHEN failure_patterns.status='resolved' THEN NULL
                            ELSE failure_patterns.resolved_at END,
           updated_at=clock_timestamp()
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(fingerprint)
    .bind(event.kind.as_str())
    .bind(&category)
    .bind(title(&event, &message))
    .bind(event.occurred_at)
    .fetch_one(&mut *db)
    .await?;

    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.failure_incidents
           (id,pattern_id,causal_incident_id,idempotency_key,kind,category,phase,severity,
            error_type,error_code,error_message,retryable,attempt_number,retry_limit,will_retry,
            work_id,work_attempt_id,llm_call_id,conversation_round_id,process_run_id,agent_id,
            run_uuid,driver_code,provider_code,model_code,tool_name,tool_call_external_id,occurred_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,
                 $21,$22,$23,$24,$25,$26,$27,$28)",
    )
    .bind(id).bind(pattern_id).bind(event.causal_incident_id).bind(event.idempotency_key)
    .bind(event.kind.as_str()).bind(category).bind(limited(event.phase, 100))
    .bind(limited(event.severity, 20)).bind(limited(event.error_type, 300))
    .bind(optional_text(event.error_code, 200)).bind(message).bind(event.retryable)
    .bind(event.attempt_number).bind(event.retry_limit).bind(event.will_retry).bind(event.work_id)
    .bind(event.work_attempt_id).bind(event.llm_call_id).bind(event.conversation_round_id)
    .bind(event.process_run_id).bind(event.agent_id).bind(event.run_uuid)
    .bind(optional_text(event.driver_code, 100)).bind(optional_text(event.provider_code, 100))
    .bind(optional_text(event.model_code, 500)).bind(optional_text(event.tool_name, 500))
    .bind(optional_text(event.tool_call_external_id, 500)).bind(event.occurred_at)
    .execute(&mut *db).await?;
    let trace = sanitizer::trace(event.trace);
    sqlx::query(
        "INSERT INTO public.failure_incident_traces
           (incident_id,schema_version,payload,redacted_fields,truncated_fields,content_hash,byte_size)
         VALUES ($1,'galaris.failure-trace/v1',$2,$3,$4,$5,$6)",
    )
    .bind(id).bind(Json(trace.payload)).bind(Json(trace.redacted)).bind(Json(trace.truncated))
    .bind(trace.hash).bind(trace.bytes)
    .execute(db).await?;
    Ok(id)
}

async fn lock_key(db: &mut PgConnection, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(key)
        .execute(db)
        .await?;
    Ok(())
}

async fn incident_id(db: &mut PgConnection, key: &str) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM public.failure_incidents WHERE idempotency_key=$1")
        .bind(key)
        .fetch_optional(db)
        .await
}

async fn enrich(
    db: &mut PgConnection,
    id: Uuid,
    event: FailureEvent<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.failure_incidents SET
           causal_incident_id=COALESCE(causal_incident_id,$2), work_id=COALESCE(work_id,$3),
           work_attempt_id=COALESCE(work_attempt_id,$4), llm_call_id=COALESCE(llm_call_id,$5),
           conversation_round_id=COALESCE(conversation_round_id,$6),
           process_run_id=COALESCE(process_run_id,$7), agent_id=COALESCE(agent_id,$8),
           run_uuid=COALESCE(run_uuid,$9), driver_code=COALESCE(driver_code,$10),
           provider_code=COALESCE(provider_code,$11), model_code=COALESCE(model_code,$12),
           tool_name=COALESCE(tool_name,$13), tool_call_external_id=COALESCE(tool_call_external_id,$14),
           retryable=COALESCE(retryable,$15), attempt_number=COALESCE(attempt_number,$16),
           retry_limit=COALESCE(retry_limit,$17), will_retry=COALESCE(will_retry,$18)
         WHERE id=$1",
    )
    .bind(id).bind(event.causal_incident_id).bind(event.work_id).bind(event.work_attempt_id)
    .bind(event.llm_call_id).bind(event.conversation_round_id).bind(event.process_run_id)
    .bind(event.agent_id).bind(event.run_uuid).bind(optional_text(event.driver_code,100))
    .bind(optional_text(event.provider_code,100)).bind(optional_text(event.model_code,500))
    .bind(optional_text(event.tool_name,500)).bind(optional_text(event.tool_call_external_id,500))
    .bind(event.retryable).bind(event.attempt_number).bind(event.retry_limit).bind(event.will_retry)
    .execute(&mut *db).await?;
    if event.trace.is_empty() {
        return Ok(());
    }
    type ExistingTrace = (
        Json<Map<String, Value>>,
        Json<Vec<String>>,
        Json<Vec<String>>,
    );
    let row: Option<ExistingTrace> = sqlx::query_as(
        "SELECT payload,redacted_fields,truncated_fields FROM public.failure_incident_traces
         WHERE incident_id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    if let Some((Json(mut payload), Json(redacted), Json(truncated))) = row
        && truncated.is_empty()
    {
        let original_len = payload.len();
        for (key, value) in event.trace {
            payload.entry(key).or_insert(value);
        }
        if payload.len() != original_len {
            let mut trace = sanitizer::trace(payload);
            trace.redacted.extend(redacted);
            sqlx::query(
                "UPDATE public.failure_incident_traces
                 SET payload=$2,redacted_fields=$3,truncated_fields=$4,content_hash=$5,byte_size=$6
                 WHERE incident_id=$1",
            )
            .bind(id)
            .bind(Json(trace.payload))
            .bind(Json(trace.redacted))
            .bind(Json(trace.truncated))
            .bind(trace.hash)
            .bind(trace.bytes)
            .execute(db)
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
async fn mark_run_recovered(db: &mut PgConnection, run: Uuid) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE public.failure_incidents SET recovered_at=clock_timestamp()
         WHERE run_uuid=$1 AND recovered_at IS NULL",
    )
    .bind(run)
    .execute(db)
    .await?
    .rows_affected())
}

/// Approval continuations span attempts. A manual retry starts a different run.
pub(crate) async fn mark_work_recovered(
    db: &mut PgConnection,
    work: Uuid,
    run: Uuid,
    agent: i32,
) {
    super::observe(db, run, async |db| {
        sqlx::query(
            "UPDATE public.failure_incidents i SET recovered_at=w.updated_at
             FROM public.work w
             WHERE w.id=$1 AND w.status='SUCCESS' AND i.work_id=w.id
               AND i.run_uuid=$2 AND i.agent_id=$3 AND i.recovered_at IS NULL
               AND i.occurred_at<=w.updated_at",
        )
        .bind(work)
        .bind(run)
        .bind(agent)
        .execute(db)
        .await?;
        Ok(())
    })
    .await;
}

pub(crate) enum ConversationRecovery {
    Round(Uuid),
    Deep(Uuid),
}

/// The caller still owns the terminal transaction. A successful result for a
/// different run, agent, or round (or an error observed later) is not evidence
/// that this incident recovered.
pub(crate) async fn mark_conversation_recovered(
    db: &mut PgConnection,
    source: ConversationRecovery,
    agent_id: i32,
    completed_at: DateTime<Utc>,
) {
    let (run, is_deep) = match source {
        ConversationRecovery::Round(id) => (id, false),
        ConversationRecovery::Deep(id) => (id, true),
    };
    super::observe(db, run, async |db| {
        sqlx::query(
            "UPDATE public.failure_incidents i SET recovered_at=$3
             WHERE i.run_uuid=$1 AND i.agent_id=$2 AND i.recovered_at IS NULL
               AND i.occurred_at<=$3 AND (
                 (NOT $4::bool AND i.conversation_round_id=$1)
                 OR ($4 AND i.conversation_round_id IS NULL AND EXISTS (
                     SELECT FROM public.llm_calls c WHERE c.id=i.llm_call_id
                     AND c.deep_submission_id=$1 AND c.agent_id=$2
                 ))
               )",
        )
        .bind(run)
        .bind(agent_id)
        .bind(completed_at)
        .bind(is_deep)
        .execute(db)
        .await?;
        Ok(())
    })
    .await;
}

fn title(event: &FailureEvent<'_>, message: &str) -> String {
    let component = [
        event.tool_name,
        event.model_code,
        event.provider_code,
        event.driver_code,
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_empty());
    let description = message.trim().lines().next().map_or_else(
        || limited(event.error_type, 300),
        |value| limited(value, 300),
    );
    if let Some(component) = component {
        limited(&format!("{component}: {description}"), 500)
    } else {
        description
    }
}

fn limited(value: &str, max_chars: usize) -> String {
    sanitizer::clean_text(value)
        .chars()
        .take(max_chars)
        .collect()
}

fn optional_text(value: Option<&str>, max_chars: usize) -> Option<String> {
    value.map(|value| limited(value, max_chars))
}

#[cfg(test)]
mod tests;
