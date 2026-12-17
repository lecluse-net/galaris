//! Match an SDK callback to the *actual* provider turn. Only a keyed operation
//! ID and a public tool name are projected into the physical call journal.
use super::*;

fn operation(
    key: &Encryption,
    turn: Uuid,
    id: &str,
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<Uuid, InferenceError> {
    let bytes = serde_json::to_vec(&(turn, id, name, arguments)).map_err(|_| STORAGE)?;
    let digest = key.authenticate(b"galaris:work-console:operation:v1", &bytes);
    Ok(Uuid::from_bytes(
        digest[..16].try_into().map_err(|_| STORAGE)?,
    ))
}

fn projection(operation: Uuid, name: &str, status: &str) -> Value {
    json!([{"id":operation,"type":"function","name":name,"status":status}])
}

/// Called before releasing the terminal provider frame. A lost or failed call
/// never authorizes a callback, even if its projection has been persisted.
pub(crate) async fn attest(
    pool: &PgPool,
    key: &Encryption,
    turn: Uuid,
    messages: &[AIMessage],
) -> Result<(), InferenceError> {
    let mut calls = messages
        .iter()
        .filter(|message| message.tool_call_external_id.is_some());
    let Some(message) = calls.next() else {
        return Ok(());
    };
    if calls.next().is_some() {
        return Err(DENIED);
    }
    let id = message.tool_call_external_id.as_deref().ok_or(DENIED)?;
    let name = message.tool_name.as_deref().ok_or(DENIED)?;
    let arguments = message.tool_arguments.as_ref().ok_or(DENIED)?;
    WorkTool::from_name(name).ok_or(DENIED)?;
    let op = operation(key, turn, id, name, arguments)?;
    let written = sqlx::query(
        "UPDATE public.llm_calls SET tool_calls=$2,updated_at=clock_timestamp()
         WHERE id=$1 AND work_id IS NOT NULL AND work_attempt_id IS NOT NULL
           AND purpose='agent.exec' AND status='running' AND deleted_at IS NULL AND tool_calls='[]'::jsonb")
        .bind(turn).bind(projection(op,name,"pending")).execute(pool).await.map_err(|_|STORAGE)?;
    (written.rows_affected() == 1).then_some(()).ok_or(DENIED)
}

impl WorkTools {
    pub(super) async fn live_inference(&self, tx: &mut Tx<'_>) -> Result<Uuid, InferenceError> {
        sqlx::query_scalar(
            "SELECT i.id FROM public.llm_inference_attempts a
             JOIN public.llm_inferences i ON i.id=a.inference_id
             JOIN public.work_attempts w ON w.id=$2 AND w.work_id=$3 AND w.lease_token=$4
                AND w.data#>'{native_text,inference_id}'=to_jsonb(i.id)
             WHERE a.id=$1 AND i.generation=a.number AND i.status='running' AND a.status='running'
               AND a.lease_expires_at>clock_timestamp() AND i.authority->'manual_driver'='true'::jsonb
               AND i.request->'run_id'=to_jsonb($5::uuid) AND i.request->>'purpose'='agent.exec'
               AND i.request#>'{origin,attempt_id}'=to_jsonb(w.id)
               AND i.request#>'{origin,work_id}'=to_jsonb(w.work_id)
             FOR SHARE OF i,a")
            .bind(self.attempt).bind(self.claim.attempt_id).bind(self.claim.work_id)
            .bind(self.lease).bind(self.claim.run_id).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)
    }

    pub(super) async fn physical_call(
        &self,
        tx: &mut Tx<'_>,
        id: String,
        definition: &Definition,
        arguments: Map<String, Value>,
    ) -> Result<EffectCall, InferenceError> {
        // Detached gateway calls have no worker lease of their own. Their
        // immutable request event links them to the signed parent attempt.
        let (turn, tools, settled) = sqlx::query_as::<_,(Uuid,Value,bool)>(
            "SELECT c.id,c.tool_calls,coalesce(c.status='completed' AND c.finish_reason='tool_use',false)
             FROM public.llm_calls c JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
             WHERE c.work_id=$1 AND c.work_attempt_id=$2 AND c.agent_run_id=$3 AND c.agent_id=$4
               AND c.purpose='agent.exec' AND c.deleted_at IS NULL AND c.inference_attempt_id IS NULL
               AND e.payload#>'{producer,parent,attempt_id}'=to_jsonb($5::uuid)
             ORDER BY c.started_at DESC,c.id DESC LIMIT 1 FOR NO KEY UPDATE OF c")
            .bind(self.claim.work_id).bind(self.claim.attempt_id).bind(self.claim.run_id)
            .bind(self.claim.agent_id).bind(self.attempt).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)?;
        let operation_id = operation(&self.key, turn, &id, &definition.name, &arguments)?;
        if !settled || tools != projection(operation_id, &definition.name, "pending") {
            return Err(DENIED);
        }
        Ok(EffectCall {
            operation_id,
            turn_id: turn,
            tool_call_id: id,
            tool_name: definition.name.clone(),
            arguments,
            policy: definition.policy,
        })
    }
}

pub(crate) async fn complete(
    tx: &mut Tx<'_>,
    call: &EffectCall,
    rejected: bool,
) -> Result<(), InferenceError> {
    let status = if rejected { "rejected" } else { "completed" };
    let written = sqlx::query(
        "UPDATE public.llm_calls SET tool_calls=$3,updated_at=clock_timestamp()
         WHERE id=$1 AND status='completed' AND deleted_at IS NULL AND tool_calls=$2",
    )
    .bind(call.turn_id)
    .bind(projection(call.operation_id, &call.tool_name, "pending"))
    .bind(projection(call.operation_id, &call.tool_name, status))
    .execute(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    (written.rows_affected() == 1).then_some(()).ok_or(DENIED)
}
