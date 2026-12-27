//! Resume a physical generation after its previous tools settled. Restoring
//! the transcript grants no right to execute another tool or replay one.
use super::*;
use crate::app::harness::checkpoint::effects::Recovery;

impl Turn {
    pub(super) fn seal_recovery(
        &self,
        chain: &Chain,
        first: usize,
        record: &str,
        key: &Encryption,
    ) -> Result<Option<String>, InferenceError> {
        let checkpoint = RigCheckpoint {
            history: self.history.clone(),
            journal: chain.journal.clone(),
            progress: RigProgress::Running,
        }
        .snapshot()
        .map_err(|_| InferenceError::Storage)?
        .into_value();
        let data = json!({"version":1,"checkpoint":checkpoint,"wire":self.chain.wire.checkpoint()?,
            "first":first,"receipt_digest":hex::encode(Sha256::digest(record.as_bytes())),
            "bytes":chain.bytes,"sensitive":chain.sensitive,"remaining":chain.remaining});
        let text = serde_json::to_string(&data).map_err(|_| InferenceError::Storage)?;
        Ok(Some(key.encrypt(&text)))
    }

    pub(in crate::app::llm::worker) async fn recover(
        tx: &mut Tx<'_>,
        context: Context,
        request: &InferenceRequest,
        frozen: &Value,
        predecessor: Uuid,
        interrupted: bool,
        encryption: Option<&Encryption>,
    ) -> Result<Option<Self>, InferenceError> {
        let Context::Work { claim, lease_token } = &context else {
            return Err(InferenceError::Forbidden);
        };
        let Some(proof) = checkpoint::recovery_proof(
            tx, claim, *lease_token, predecessor, request.run_id, interrupted,
        ).await? else {
            return Ok(None);
        };
        let key = encryption.ok_or(InferenceError::Forbidden)?;
        let source = if interrupted {
            predecessor
        } else {
            claim.attempt_id
        };
        let mut proof = checkpoint::read(tx, claim.work_id, source, Kind::Tools, &proof).await?;
        let decode = |field: &str| {
            key.decrypt(proof[field].as_str().ok_or(InferenceError::Forbidden)?)
                .map_err(|_| InferenceError::Forbidden)
        };
        let record = decode("record")?;
        let (work, attempt, run, reads): (Uuid, Uuid, Uuid, Vec<Read>) =
            serde_json::from_str(&record).map_err(|_| InferenceError::Forbidden)?;
        let mut data: Value =
            serde_json::from_str(&decode("recovery")?).map_err(|_| InferenceError::Forbidden)?;
        if (work, attempt, run) != (claim.work_id, source, request.run_id)
            || reads.is_empty()
            || data["version"] != 1
            || data["receipt_digest"] != hex::encode(Sha256::digest(record.as_bytes()))
        {
            return Err(InferenceError::Forbidden);
        }
        let snapshot = Checkpoint::read(data["checkpoint"].clone(), "internal", &run.to_string())
            .and_then(Checkpoint::into_rig)
            .map_err(|_| InferenceError::Forbidden)?;
        let allowance = allowance(tx, frozen).await?;
        let remaining: Queue =
            serde_json::from_value(data.get("remaining").cloned().unwrap_or_else(|| json!([])))
                .map_err(|_| InferenceError::Forbidden)?;
        if !matches!(snapshot.progress, RigProgress::Running)
            || json!(snapshot.history) != json!(request.history)
            || snapshot.journal.calls().len() > allowance
            || !snapshot.journal.calls().eq(reads
                .iter()
                .map(|r| &r.call)
                .chain(remaining.iter().map(|(c, _)| c)))
            || remaining.iter().any(|(c, _)| {
                Some(c.turn_id) != reads.last().map(|r| r.call.turn_id)
                    || !matches!(
                        snapshot.journal.recovery(c),
                        Ok(Recovery::Ready {
                            approval_request_id: None
                        })
                    )
            })
        {
            return Err(InferenceError::Forbidden);
        }
        for r in &reads {
            if snapshot
                .journal
                .authorization_request(&r.call)
                .map_err(|_| InferenceError::Forbidden)?
                != r.approval
            {
                return Err(InferenceError::Forbidden);
            }
            let Ok(Recovery::ReuseReceipt { receipt, success }) =
                snapshot.journal.recovery(&r.call)
            else {
                return Err(InferenceError::Forbidden);
            };
            let digest = hex::encode(Sha256::digest(
                serde_json::to_vec(&r.content).map_err(|_| InferenceError::Storage)?,
            ));
            if success == r.rejected || receipt != &json!({"digest":digest,"rejected":r.rejected}) {
                return Err(InferenceError::Forbidden);
            }
        }
        let first: usize =
            serde_json::from_value(data["first"].clone()).map_err(|_| InferenceError::Forbidden)?;
        let mut wire = ToolTurn::restore(data["wire"].clone())?;
        if remaining.is_empty() {
            wire = advance_wire(&wire, reads.get(first..).ok_or(InferenceError::Forbidden)?)?;
            wire.preserve_client_history = true;
        }
        let chain = Chain {
            wire,
            remaining,
            journal: snapshot.journal,
            reads,
            sensitive: serde_json::from_value(data["sensitive"].clone())
                .map_err(|_| InferenceError::Forbidden)?,
            bytes: serde_json::from_value(data["bytes"].clone())
                .map_err(|_| InferenceError::Forbidden)?,
        };
        let current = claim.attempt_id;
        let token = *lease_token;
        let turn = Self {
            history: snapshot.history,
            allowance,
            context,
            chain,
            definitions: Vec::new(),
        };
        turn.verify(tx, encryption).await?;
        if interrupted {
            // The original attempt stays immutable. Publish only under the
            // replacement attempt, after validating every live tool grant.
            let record = serde_json::to_string(&(work, current, run, &turn.chain.reads))
                .map_err(|_| InferenceError::Storage)?;
            data["receipt_digest"] = json!(hex::encode(Sha256::digest(record.as_bytes())));
            proof["record"] = json!(key.encrypt(&record));
            proof["recovery"] = json!(
                key.encrypt(&serde_json::to_string(&data).map_err(|_| InferenceError::Storage)?)
            );
            let Context::Work { claim, .. } = &turn.context else {
                return Err(InferenceError::Forbidden);
            };
            checkpoint::save_restored_tools(tx, claim, token, proof).await?;
        }
        Ok(Some(turn))
    }
}
