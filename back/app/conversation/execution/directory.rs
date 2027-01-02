//! Seal each batch under its live Chat lease, atomically with local effects.
//! Once an effect is committed the input cannot be submitted as a new turn.
use super::*;
use crate::app::inference::store::files;
use crate::app::conversation::mcp_port::native::{self, Binding, Context, ToolReceipt};

/// Existing encrypted directories contain the first three fields only.
#[derive(serde::Deserialize)]
pub(crate) struct Directory<T>(
    pub(crate) T,
    pub(crate) i32,
    pub(crate) Vec<ToolReceipt>,
    #[serde(default)] pub(crate) Vec<Binding>,
);

/// Deep and historical turns use an inline encrypted directory. Native v1
/// turns retain the same authenticated ciphertext in their private run.
pub(in crate::app::conversation) async fn sealed_record(
    inference: Uuid,
    proof: &Value,
) -> Result<String, InferenceError> {
    match proof {
        Value::String(record) => Ok(record.clone()),
        Value::Object(_) => {
            let record = files::read_blob(inference, proof)
                .await
                .map_err(store_error)?;
            record
                .as_str()
                .map(str::to_owned)
                .ok_or(InferenceError::Storage)
        }
        _ => Err(InferenceError::Forbidden),
    }
}

/// Read only the sealed directory belonging to this supervised call's
/// attempt. A later turn in the same room is not evidence for this one.
pub(crate) async fn supervised_tools(
    db: &mut sqlx::PgConnection,
    round: Uuid,
    attempt: Uuid,
    agent: i32,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let source: Option<(Uuid, Uuid, i32, Value)> = sqlx::query_as(
        "SELECT a.id,a.lease_token,r.requester_user_id,a.inference_admission->'native_directory'
         FROM public.llm_inference_attempts t
         JOIN public.llm_inferences i ON i.id=t.inference_id
         JOIN public.conversation_round_attempts a ON a.id=i.id
         JOIN public.conversation_rounds r ON r.id=a.round_id
         JOIN public.messenger_rooms m ON m.id=r.room_id AND m.deleted_at IS NULL
         JOIN public.connections c ON c.id=m.connection_id AND c.active AND c.agent_id=$3
         WHERE t.id=$2 AND a.round_id=$1 AND a.worker_id=$4 AND r.voice_session_id IS NULL
           AND r.requester_user_id=i.requester_user_id AND r.driver_code='internal'
           AND i.authority->>'source_kind'='conversation'
           AND i.authority#>'{origin_claim,round_id}'=to_jsonb(a.round_id)
           AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(a.id)
           AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(a.lease_token)
           AND a.inference_admission ? 'native_directory'",
    )
    .bind(round)
    .bind(attempt)
    .bind(agent)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some((inference, lease, requester, proof)) = source else { return Ok(Vec::new()) };
    let sealed = sealed_record(inference, &proof).await?;
    let text = key.decrypt(&sealed).map_err(|_| InferenceError::Forbidden)?;
    let Directory(claim, user, reads, _): Directory<RoundClaim> =
        serde_json::from_str(&text).map_err(|_| InferenceError::Forbidden)?;
    if (claim.round_id, claim.attempt_id, claim.lease_token, claim.agent_id, user)
        != (round, inference, lease, agent, requester)
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(reads)
}

fn binding(context: &Context) -> Result<(Value, i32), InferenceError> {
    match context {
        Context::Conversation { claim, requester, .. } => Ok((json!(claim), *requester)),
        Context::Deep { claim, requester, .. } => Ok((json!(claim), *requester)),
        Context::Work { .. } => Err(InferenceError::Forbidden),
    }
}

pub(crate) async fn remaining(
    tx: &mut Transaction<'_, Postgres>,
    context: &Context,
) -> Result<usize, InferenceError> {
    let (query, id, owner, lease) = match context {
        Context::Deep { claim, .. } => (
            "SELECT inference_admission FROM public.deep_submissions
             WHERE id=$1 AND session_id=$2 AND lease_token=$3 AND state='running' AND NOT stop_requested",
            claim.submission_id,
            claim.session_id,
            claim.lease_token,
        ),
        Context::Conversation { claim, .. } => (
            "SELECT CASE WHEN r.response_only THEN '{}'::jsonb ELSE a.inference_admission END
             FROM public.conversation_round_attempts a JOIN public.conversation_rounds r ON r.id=a.round_id
             WHERE a.id=$1 AND a.round_id=$2 AND a.lease_token=$3 AND a.status='CLAIMED'",
            claim.attempt_id,
            claim.round_id,
            claim.lease_token,
        ),
        Context::Work { .. } => return Err(InferenceError::Forbidden),
    };
    let budget: Value = sqlx::query_scalar(query)
        .bind(id)
        .bind(owner)
        .bind(lease)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let Some(limit) = budget["tool_call_limit"]
        .as_u64()
        .filter(|n| (1..=5_000).contains(n))
    else {
        return Ok(0);
    };
    let used = budget["tool_calls_used"]
        .as_u64()
        .ok_or(InferenceError::Forbidden)?;
    Ok(limit.saturating_sub(used) as usize)
}

pub(crate) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    context: &Context,
    reads: &[ToolReceipt],
    sensitive: &[Binding],
    added: usize,
    key: &Encryption,
) -> Result<(), InferenceError> {
    let (claim, requester) = binding(context)?;
    let mut submissions = json!({});
    for read in reads
        .iter()
        .filter(|r| !r.rejected && r.call.tool_name == "work_run")
    {
        if let Some(id) =
            crate::app::conversation::work_command::submit::result_id(&read.content, true)
        {
            submissions[id.to_string()] = json!(read.call.operation_id);
        }
    }
    let changed = reads.iter().any(|receipt| {
        !receipt.rejected
            && receipt.call.policy != crate::app::conversation::execution_port::checkpoint::effects::EffectPolicy::Read
    });
    if changed && !matches!(context, Context::Conversation { .. }) {
        return Err(InferenceError::Forbidden);
    }
    let sealed = serde_json::to_string(&(claim, requester, reads, sensitive))
        .map_err(|_| InferenceError::Storage)?;
    let added = i32::try_from(added).map_err(|_| InferenceError::BudgetExhausted)?;
    let (query, id, owner, lease) = match context {
        Context::Deep { claim, .. } => (
            "UPDATE public.deep_submissions d
                SET inference_admission=d.inference_admission||jsonb_build_object(
                    'native_directory',$4::jsonb,
                    'tool_calls_used',(d.inference_admission->>'tool_calls_used')::integer+$5)
              WHERE d.id=$1 AND d.session_id=$2 AND d.lease_token=$3 AND d.state='running'
                AND NOT d.stop_requested AND d.lease_until>clock_timestamp() AND NOT $6::boolean AND $7::jsonb='{}'::jsonb
                AND (d.inference_admission->>'tool_calls_used')::integer+$5
                    <=(d.inference_admission->>'tool_call_limit')::integer
              RETURNING NULL::uuid",
            claim.submission_id,
            claim.session_id,
            claim.lease_token,
        ),
        Context::Conversation { claim, .. } => (
            "UPDATE public.conversation_round_attempts a
                SET inference_admission=a.inference_admission||jsonb_build_object(
                    'native_directory',$4::jsonb,
                    'tool_calls_used',(a.inference_admission->>'tool_calls_used')::integer+$5)
                    ||CASE WHEN $6::boolean THEN jsonb_build_object('native_effect',true) ELSE '{}'::jsonb END
                    ||CASE WHEN $7::jsonb<>'{}'::jsonb THEN jsonb_build_object('native_submissions',$7::jsonb) ELSE '{}'::jsonb END
               FROM public.conversation_rounds r
              WHERE a.id=$1 AND a.round_id=$2 AND a.lease_token=$3 AND a.status='CLAIMED'
                AND r.id=a.round_id AND r.lease_token=$3 AND r.control_action IS NULL
                AND r.lease_expires_at>clock_timestamp() AND r.status IN ('CLAIMED','RUNNING')
                AND (a.inference_admission->>'tool_calls_used')::integer+$5
                    <=(a.inference_admission->>'tool_call_limit')::integer
              RETURNING r.room_id",
            claim.attempt_id,
            claim.round_id,
            claim.lease_token,
        ),
        Context::Work { .. } => return Err(InferenceError::Forbidden),
    };
    let mut record = Value::String(key.encrypt(&sealed));
    if matches!(context, Context::Conversation { .. })
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.llm_inferences WHERE id=$1 AND request ? 'run_file')",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        record = files::write_blob(id, &record).await.map_err(store_error)?;
    }
    let room = sqlx::query_scalar::<_, Option<Uuid>>(query)
        .bind(id)
        .bind(owner)
        .bind(lease)
        .bind(record)
        .bind(added)
        .bind(changed)
        .bind(submissions)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    if added > 0 && let Some(room) = room {
        crate::app::conversation::activity::notify(tx, room, owner)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    Ok(())
}

pub(in crate::app::conversation) async fn verify(
    tx: &mut Transaction<'_, Postgres>,
    claim: &OriginClaim,
    requester: Option<i32>,
    proof: &Value,
    key: Option<&Encryption>,
    completed_at: DateTime<Utc>,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    verify_at(tx, claim, requester, proof, key, Some(completed_at)).await
}

/// A provisional response must still own its live lease. Only terminal
/// projection can rely on authority at a recorded completion time.
pub(in crate::app::conversation) async fn verify_at(
    tx: &mut Transaction<'_, Postgres>,
    claim: &OriginClaim,
    requester: Option<i32>,
    proof: &Value,
    key: Option<&Encryption>,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    let key = key.ok_or(InferenceError::Forbidden)?;
    let record = sealed_record(claim.inference_id(), proof).await?;
    let text = key
        .decrypt(&record)
        .map_err(|_| InferenceError::Forbidden)?;
    let Directory(source, user, reads, sensitive): Directory<Value> =
        serde_json::from_str(&text).map_err(|_| InferenceError::Forbidden)?;
    if Some(user) != requester || (reads.is_empty() && sensitive.is_empty()) {
        return Err(InferenceError::Forbidden);
    }
    let context = match claim {
        OriginClaim::Round(claim) => Context::Conversation {
            terminal_at,
            claim: claim.clone(),
            requester: user,
        },
        OriginClaim::Deep(claim) => Context::Deep {
            terminal_at,
            key: None,
            claim: claim.clone(),
            requester: user,
        },
    };
    if binding(&context)?.0 != source {
        return Err(InferenceError::Forbidden);
    }
    native::verify_sensitive_context(tx, &context, &sensitive).await?;
    for receipt in &reads {
        if receipt.approval.is_some() {
            return Err(InferenceError::Forbidden);
        }
        receipt.verify(tx, &context, key).await?;
    }
    Ok(reads)
}
