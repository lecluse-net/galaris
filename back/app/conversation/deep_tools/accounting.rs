//! Public accounting for Claude directory reads. Only the encrypted checkpoint
//! owns the arguments, result and provider ID. This projection grants no access.
use super::*;
use crate::app::harness::contracts::AIMessage;

fn identity(
    key: &Encryption,
    submission: Uuid,
    provider_id: &str,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Uuid, InferenceError> {
    // The SDK may reorder the directory's scalar arguments before the callback.
    let ordered: BTreeMap<_, _> = arguments.iter().collect();
    let bytes = serde_json::to_vec(&(submission, provider_id, name, ordered))
        .map_err(|_| InferenceError::Storage)?;
    let digest = key.authenticate(b"galaris:deep:directory:v1", &bytes);
    Ok(Uuid::from_bytes(
        digest[..16]
            .try_into()
            .map_err(|_| InferenceError::Storage)?,
    ))
}

/// Record the whole batch against the precise turn before releasing the last frame.
pub(crate) async fn propose(
    pool: &PgPool,
    key: &Encryption,
    turn: Uuid,
    submission: Uuid,
    messages: &[AIMessage],
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let mut tools = Vec::new();
    for message in messages {
        let Some(provider_id) = message.tool_call_external_id.as_deref() else {
            continue;
        };
        let name = message.tool_name.as_deref().ok_or(denied)?;
        DirectoryRead::from_name(name).ok_or(denied)?;
        let arguments = message.tool_arguments.as_ref().ok_or(denied)?;
        let id = identity(key, submission, provider_id, name, arguments)?;
        tools.push(json!({"id":id, "type":"function", "name":name, "status":"pending"}));
    }
    if tools.is_empty() {
        return Err(denied);
    }
    let written = sqlx::query(
        "UPDATE public.llm_calls SET tool_calls=$3, updated_at=clock_timestamp()
         WHERE id=$1 AND deep_submission_id=$2 AND agent_run_id=$2
           AND purpose='conversation.deep' AND status='running'
           AND deleted_at IS NULL AND tool_calls='[]'::jsonb",
    )
    .bind(turn)
    .bind(submission)
    .bind(json!(tools))
    .execute(pool)
    .await
    .map_err(|_| InferenceError::Storage)?;
    (written.rows_affected() == 1).then_some(()).ok_or(denied)
}

/// The Deep effect journal uses the submission as its turn across approval waits.
pub(in crate::app::conversation) async fn complete(
    db: &mut Tx<'_>,
    key: &Encryption,
    call: &EffectCall,
    succeeded: bool,
) -> Result<(), InferenceError> {
    let id = identity(
        key,
        call.turn_id,
        &call.tool_call_id,
        &call.tool_name,
        &call.arguments,
    )?;
    let proposal = json!({"id":id, "name":call.tool_name, "status":"pending"});
    settle(
        db,
        call.turn_id,
        proposal,
        if succeeded { "completed" } else { "rejected" },
    )
    .await
}

/// A stopped or invalidated approval cannot leave an outstanding proposal.
pub(in crate::app::conversation) async fn reject_pending(
    db: &mut Tx<'_>,
    submission: Uuid,
) -> Result<(), InferenceError> {
    settle(db, submission, json!({"status":"pending"}), "rejected").await
}

async fn settle(
    db: &mut Tx<'_>,
    submission: Uuid,
    proposal: Value,
    status: &str,
) -> Result<(), InferenceError> {
    // Keep sibling calls and their order. Historical checkpoints may predate
    // this projection, and a replay must never append or rewrite a settled tool.
    sqlx::query(
        "UPDATE public.llm_calls c SET tool_calls=(
           SELECT jsonb_agg(CASE WHEN tool @> $2::jsonb
               THEN jsonb_set(tool,'{status}',to_jsonb($3::text)) ELSE tool END ORDER BY pos)
           FROM jsonb_array_elements(c.tool_calls) WITH ORDINALITY AS batch(tool,pos)
         ), updated_at=clock_timestamp()
         WHERE c.deep_submission_id=$1 AND c.agent_run_id=$1 AND c.purpose='conversation.deep'
           AND c.status='completed' AND c.finish_reason='tool_use' AND c.deleted_at IS NULL
           AND c.tool_calls @> jsonb_build_array($2::jsonb)",
    )
    .bind(submission)
    .bind(proposal)
    .bind(status)
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(())
}
