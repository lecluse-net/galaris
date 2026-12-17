//! A new analysis checkpoints only a count, a length and a rolling digest.
//! Each batch already has a durable result. Read the ordered receipts once
//! when composing the synthesis, and only its receipt for an authorized read.

use super::*;
use crate::app::harness::contracts::AIResult;
use crate::app::llm::store::hydrate_result;

pub(super) fn batch_id(analysis: Uuid, number: usize) -> Uuid {
    Uuid::new_v5(&analysis, format!("document-batch:{number}").as_bytes())
}

pub(super) fn receipt(
    previous: &str,
    batch: Uuid,
    result: &AIResult,
) -> Result<Value, InferenceError> {
    let attempt = result
        .metadata
        .get("attempt_id")
        .and_then(Value::as_str)
        .and_then(|v| v.parse().ok())
        .ok_or(DENIED)?;
    Ok(json!(digest(previous, batch, attempt, &result.result)))
}

fn digest(previous: &str, batch: Uuid, attempt: Uuid, text: &str) -> String {
    hex::encode(
        Sha256::new()
            .chain_update(previous.as_bytes())
            .chain_update(batch.as_bytes())
            .chain_update(attempt.as_bytes())
            .chain_update(text.as_bytes())
            .finalize(),
    )
}

async fn load(
    tx: &mut Tx<'_>,
    analysis: Uuid,
    agent: i32,
    batches: &[Uuid],
    expected: &str,
    limit: usize,
) -> Result<Vec<String>, InferenceError> {
    let rows = sqlx::query_as::<_, (Uuid, Uuid, Value)>(
        "SELECT i.id,a.id,a.result FROM unnest($1::uuid[]) WITH ORDINALITY AS b(id,ord)
         JOIN llm_inferences i ON i.id=b.id
         JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
         WHERE i.status='completed' AND a.status='completed' AND a.result ? 'run_file'
           AND i.request->>'purpose'=$2 AND i.request->'agent_id'=to_jsonb($3::int)
           AND i.authority->>'source_kind'=$4 AND i.authority->>'source_id'=$5::uuid::text
           AND i.authority->'origin_claim'=jsonb_build_object('analysis',$5::uuid,'batch',i.id)
         ORDER BY b.ord",
    )
    .bind(batches)
    .bind(PURPOSE)
    .bind(agent)
    .bind(KIND)
    .bind(analysis)
    .fetch_all(&mut **tx)
    .await
    .map_err(storage)?;
    if rows.len() != batches.len() {
        return Err(InferenceError::Cancelled);
    }
    let mut previous = String::new();
    let mut remaining = limit;
    let mut texts = Vec::with_capacity(rows.len());
    for (batch, attempt, reference) in rows {
        let result = hydrate_result(batch, attempt, reference)
            .await
            .map_err(batch_error)?;
        let text = result["result"].as_str().ok_or(DENIED)?;
        if result["success"] != true || text.trim().is_empty() {
            return Err(DENIED);
        }
        remaining = remaining.checked_sub(text.chars().count()).ok_or(INVALID)?;
        previous = digest(&previous, batch, attempt, text);
        texts.push(text.to_owned());
    }
    if previous != expected {
        return Err(InferenceError::Cancelled);
    }
    Ok(texts)
}

impl Run {
    pub(super) async fn observations(
        &self,
        tx: &mut Tx<'_>,
        count: usize,
    ) -> Result<Vec<String>, InferenceError> {
        if let Some(expected) = self.checkpoint["evidence_digest"].as_str() {
            let batches = (0..count).map(|n| batch_id(self.id, n)).collect::<Vec<_>>();
            load(tx, self.id, self.agent_id, &batches, expected, MAX_EVIDENCE).await
        } else {
            // An analysis already under way at upgrade may have inline data.
            let saved: Vec<String> = serde_json::from_value(self.checkpoint["observations"].clone())
                .map_err(|_| DENIED)?;
            if saved.len() != count {
                return Err(DENIED);
            }
            Ok(saved)
        }
    }
}

pub(in crate::app::llm::analysis_read) async fn restore_answer(
    tx: &mut Tx<'_>,
    analysis: Uuid,
    agent: i32,
    output: &mut Value,
) -> Result<(), InferenceError> {
    let expected = output["answer_digest"].as_str().ok_or(DENIED)?;
    let count = output["coverage"]["expected_batches"]
        .as_u64()
        .filter(|n| (1..512).contains(n) && output["coverage"]["completed_batches"] == *n)
        .ok_or(DENIED)?;
    let batch = batch_id(analysis, count as usize);
    let mut answer = load(
        tx,
        analysis,
        agent,
        &[batch],
        expected,
        990_000,
    )
    .await
    .map_err(|error| match error {
        InferenceError::Cancelled => InferenceError::Unavailable("Missing analysis receipt."),
        error => error,
    })?;
    output.as_object_mut().ok_or(DENIED)?.remove("answer_digest");
    output["answer"] = json!(answer.pop().ok_or(DENIED)?);
    if output.to_string().len() > 990_000 {
        return Err(DENIED);
    }
    Ok(())
}
