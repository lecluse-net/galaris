//! A deferred native batch is one paid assistant turn. Save either its
//! committed receipts together with the remaining prepared calls.
use super::*;
use crate::app::{
    orchestration::checkpoint::effects::Recovery, inference::contracts::PromptMessage,
    inference::store::{files, record_control},
};
use native::conversation_approval as approval;

const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

#[derive(serde::Deserialize)]
struct Saved {
    version: u8,
    inference: Uuid,
    attempt: Uuid,
    turn: Uuid,
    settled: bool,
    history: Vec<PromptMessage>,
    allowance: usize,
    wire: Value,
    journal: Value,
    reads: Vec<Read>,
    sensitive: Vec<Binding>,
    bytes: usize,
    batch: Batch,
    #[serde(default)]
    remaining: Queue,
}

fn question(context: &Context, batch: &Batch) -> Option<Uuid> {
    let (call, binding) = batch.queued.front()?;
    (matches!(context, Context::Work { .. }) && batch.queued.len() == 1
        && call.tool_name == crate::app::messenger::questions::TOOL && !approval::required(context,binding))
        .then_some(call.operation_id)
}

fn pending(context: &Context, batch: &Batch) -> Vec<Uuid> {
    batch
        .queued
        .iter()
        .filter(|(_, binding)| approval::required(context, binding))
        .map(|(call, _)| call.operation_id)
        .collect()
}

impl PendingBatch {
    pub(super) async fn checkpoint(
        &self,
        tx: &mut Tx<'_>,
        inference: Uuid,
        turn: Uuid,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        if matches!(self.turn.context, Context::Deep { .. }) {
            return Ok(());
        }
        let attempt = sqlx::query_scalar(
            "SELECT a.id FROM llm_inferences i
               JOIN llm_inference_attempts a ON i.id=a.inference_id AND i.generation=a.number
               JOIN llm_calls c ON c.inference_attempt_id=a.id
              WHERE i.id=$1 AND c.id=$2 AND (i.request ? 'run_file' OR $3)",
        )
        .bind(inference)
        .bind(turn)
        .bind(self.human_reply)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| STORAGE)?;
        if let Some(attempt) = attempt {
            self.turn
                .save_batch(tx, inference, attempt, turn, key, &self.chain, &self.batch)
                .await?;
        }
        Ok(())
    }
}

impl Turn {
    pub(super) async fn save_batch(
        &self,
        tx: &mut Tx<'_>,
        inference: Uuid,
        attempt: Uuid,
        turn: Uuid,
        key: &Encryption,
        chain: &Chain,
        batch: &Batch,
    ) -> Result<(), InferenceError> {
        let settled = batch.queued.is_empty();
        let waits = pending(&self.context, batch);
        // The configured ceiling applies to all tools together, including
        // approval waits. Only these UUIDs belong in the SQL marker.
        if waits.len() > self.allowance {
            return Err(InferenceError::BudgetExhausted);
        }
        let data = json!({
            "version":1,"inference":inference,"attempt":attempt,"turn":turn,"settled":settled,
            "history":self.history,"allowance":self.allowance,"wire":self.chain.wire.checkpoint()?,
            "journal":chain.journal,"reads":chain.reads,"sensitive":chain.sensitive,
            "bytes":chain.bytes,"batch":batch,"remaining":chain.remaining
        });
        let text = serde_json::to_string(&data).map_err(|_| STORAGE)?;
        let blob = files::write_blob(inference, &json!(key.encrypt(&text)))
            .await
            .map_err(|_| STORAGE)?;
        let marker = json!({"attempt":attempt,"turn":turn,"settled":settled,
                           "waits":waits,"blob":blob,"question":question(&self.context,batch)});
        let result = sqlx::query(
            "UPDATE llm_inferences i SET revision=revision+1,
                 authority=jsonb_set(authority,'{approval_batch}',$2::jsonb)
              WHERE id=$1 AND status='running'
                AND ((NOT $3 AND NOT authority ? 'approval_batch') OR
                    ($3 AND NOT authority ? 'approval_batch' AND i.authority->>'source_kind'='work'
                     AND EXISTS (SELECT FROM work_attempts w
                       WHERE w.id=(i.authority#>>'{origin_claim,claim,attempt_id}')::uuid
                         AND w.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                         AND w.work_id::text=i.authority->>'source_id'
                         AND w.data#>'{native_tools,effects,-1,turn_id}'=$2::jsonb->'turn')) OR
                    ($3 AND authority#>'{approval_batch,turn}'=$2::jsonb->'turn'
                     AND authority#>'{approval_batch,attempt}'=$2::jsonb->'attempt'
                     AND authority#>'{approval_batch,settled}'='false'::jsonb))",
        )
        .bind(inference)
        .bind(marker)
        .bind(settled)
        .execute(&mut **tx)
        .await
        .map_err(|_| STORAGE)?;
        if result.rows_affected() != 1 {
            return Err(DENIED);
        }
        // A newly proposed batch still has an open physical call. Its wait
        // is recorded by finish_tool_turn_in after the usage is available.
        if settled {
            record_control(tx, inference).await.map_err(|_| STORAGE)?;
        } else if question(&self.context,batch).is_none()
            && let Context::Work { claim, lease_token } = &self.context {
            checkpoint::mark_approval_batch(tx, claim, *lease_token, inference).await?;
        }
        Ok(())
    }
}

/// A stale worker must not discharge a batch that was taken over. Keep the
/// same row locks through the receipt write, and check expiry before commit.
pub(super) async fn locked(
    tx: &mut Tx<'_>,
    claim: &Claim,
) -> Result<Option<Value>, InferenceError> {
    let lease = claim.lease;
    sqlx::query_scalar(
        "SELECT i.authority->'approval_batch' FROM llm_inferences i
           JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
          WHERE i.id=$1 AND i.status='running' AND (i.deadline_at IS NULL OR i.deadline_at>clock_timestamp())
            AND a.id=$2 AND a.status='running' AND a.lease_token=$3
            AND a.lease_expires_at>clock_timestamp() FOR UPDATE OF i,a",
    ).bind(lease.inference_id).bind(lease.attempt_id).bind(lease.token)
     .fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)
}

impl Saved {
    fn restore(
        self,
        claim: &Claim,
        request: &InferenceRequest,
        marker: &Value,
        context: Context,
    ) -> Result<PendingBatch, InferenceError> {
        let journal = EffectJournal::read(self.journal, request.run_id).map_err(|_| DENIED)?;
        let human = question(&context,&self.batch);
        if marker["question"] != json!(human) || self.version != 1
            || self.inference != claim.lease.inference_id
            || self.attempt != claim.lease.attempt_id
            || marker["attempt"] != json!(self.attempt)
            || marker["turn"] != json!(self.turn)
            || marker["settled"] != self.settled
            || self.history != request.history
            || journal.calls().len() > self.allowance
            || self.settled != self.batch.queued.is_empty()
            || marker["waits"] != json!(pending(&context, &self.batch))
            || !journal.calls().eq(self
                .reads
                .iter()
                .map(|r| &r.call)
                .chain(self.batch.queued.iter().chain(&self.remaining).map(|(call, _)| call)))
            || self.batch.queued.iter().chain(&self.remaining).any(|(call, _)| {
                call.turn_id != self.turn
                    || !matches!(
                        journal.recovery(call),
                        Ok(Recovery::Ready {
                            approval_request_id: None
                        })
                    )
            })
        {
            return Err(DENIED);
        }
        for r in &self.reads {
            let Ok(Recovery::ReuseReceipt { receipt, success }) = journal.recovery(&r.call) else {
                return Err(DENIED);
            };
            let digest = hex::encode(Sha256::digest(
                serde_json::to_vec(&r.content).map_err(|_| STORAGE)?,
            ));
            if success == r.rejected
                || receipt != &json!({"digest":digest,"rejected":r.rejected})
                || journal.authorization_request(&r.call).map_err(|_| DENIED)? != r.approval
            {
                return Err(DENIED);
            }
        }
        let mut wire = ToolTurn::restore(self.wire)?;
        if self.settled {
            let receipts = self.reads.get(self.batch.first..).ok_or(DENIED)?;
            if receipts.iter().any(|r| r.call.turn_id != self.turn) {
                return Err(DENIED);
            }
            if self.remaining.is_empty() {
                let first = self
                    .reads
                    .iter()
                    .rposition(|r| r.call.turn_id != self.turn)
                    .map_or(0, |i| i + 1);
                wire = advance_wire(&wire, &self.reads[first..])?;
            }
        } else if self.batch.first != self.reads.len() || (human.is_none() && pending(&context, &self.batch).is_empty())
        {
            return Err(DENIED);
        }
        let chain = Chain {
            wire,
            journal,
            reads: self.reads,
            sensitive: self.sensitive,
            bytes: self.bytes,
            remaining: self.remaining,
        };
        Ok(PendingBatch {
            human_reply: human.is_some(),
            turn: Turn {
                history: self.history,
                allowance: self.allowance,
                context,
                definitions: Vec::new(),
                chain: chain.clone(),
            },
            chain,
            batch: self.batch,
        })
    }
}

pub(super) async fn resume(
    store: &InferenceStore,
    pool: &PgPool,
    request: &InferenceRequest,
    claim: &Claim,
    key: Option<&Encryption>,
    shutdown: &CancellationToken,
) -> Result<Option<Resume>, InferenceError> {
    let inference = claim.lease.inference_id;
    if claim.request.get("run_file").is_none() && !matches!(request.origin, InferenceOrigin::Work { .. }) {
        return Ok(None);
    }
    let Some(marker) = sqlx::query_scalar::<_, Value>(
        "SELECT authority->'approval_batch' FROM llm_inferences
          WHERE id=$1 AND authority ? 'approval_batch'",
    )
    .bind(inference)
    .fetch_optional(pool)
    .await
    .map_err(|_| STORAGE)?
    else {
        return Ok(None);
    };
    let key = key.ok_or(DENIED)?;
    let blob = files::read_blob(inference, &marker["blob"])
        .await
        .map_err(|_| STORAGE)?;
    let text = key
        .decrypt(blob.as_str().ok_or(DENIED)?)
        .map_err(|_| DENIED)?;
    let saved: Saved = serde_json::from_str(&text).map_err(|_| DENIED)?;
    let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
    let context = match request.origin {
        InferenceOrigin::Work { .. } => {
            let proof = claim.authority.origin_claim.as_ref().ok_or(DENIED)?;
            Context::Work {
                claim: serde_json::from_value(proof["claim"].clone()).map_err(|_| DENIED)?,
                lease_token: serde_json::from_value(proof["lease_token"].clone())
                    .map_err(|_| DENIED)?,
            }
        }
        InferenceOrigin::Conversation { .. } => {
            Box::pin(conversation::execution::authorize_bound_call(
                &mut tx,
                inference,
                request,
                &claim.authority,
                Some(key),
                false,
            ))
            .await?
            .directory
            .ok_or(DENIED)?
        }
        _ => return Err(DENIED),
    };
    let turn = saved.turn;
    let settled = saved.settled;
    let restored = Box::new(saved.restore(claim, request, &marker, context)?);
    restored.check(&mut tx, claim, request, key).await?;
    // A user may pause or resume while the sealed batch is being read.
    // That flag is independent of the immutable continuation.
    let current = locked(&mut tx, claim).await?.ok_or(DENIED)?;
    if ["attempt", "turn", "settled", "waits", "blob", "question"]
        .iter()
        .any(|field| current[*field] != marker[*field])
    {
        return Err(DENIED);
    }
    tx.commit().await.map_err(|_| STORAGE)?;
    let chain = if settled {
        Box::new(restored.chain)
    } else {
        Box::pin(restored.run(store, pool, Some(key), claim, request, shutdown)).await?
    };
    Ok(Some(Resume::Continue(turn, chain)))
}
