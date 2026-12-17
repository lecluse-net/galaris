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
            "bytes":chain.bytes,"sensitive":chain.sensitive});
        let text = serde_json::to_string(&data).map_err(|_| InferenceError::Storage)?;
        Ok((text.len() <= MAX_TRANSCRIPT_BYTES).then(|| key.encrypt(&text)))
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
        let proof = if interrupted {
            Some(sqlx::query_scalar::<_,Value>(
                "SELECT p.data->'native_tools' FROM public.work_attempts a
                 JOIN public.work_attempts p ON p.work_id=a.work_id AND p.id=$4 AND p.attempt_number=a.attempt_number-1
                 JOIN public.llm_inferences i ON p.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                 WHERE a.id=$1 AND a.work_id=$2 AND a.lease_token=$3 AND a.status='CLAIMED' AND a.finished_at IS NULL
                   AND a.data->'native_restore_from'=to_jsonb(p.id) AND a.data->'native_retry_of'=to_jsonb(p.id)
                   AND NOT p.data ? 'native_pending_effect'
                   AND NOT a.data ?| ARRAY['native_wait','native_pending_effect'] AND ((p.status='ERROR' AND i.status='interrupted')
                      OR (p.status='CANCELLED' AND p.data ? 'native_pause_by'
                          AND i.status IN ('completed','failed','stopped','interrupted')))
                   AND i.request->'run_id'=to_jsonb($5::uuid) AND i.authority#>'{origin_claim,claim,attempt_id}'=to_jsonb(p.id)
                   AND (p.data->'native_tools'=a.data->'native_tools'
                     OR a.data->'native_tools'=jsonb_build_object(
                       'effects',p.data#>'{native_tools,effects}',
                       'record','restore:v1:'||encode(sha256(convert_to((p.data->'native_tools')::text,'UTF8')),'hex'),
                       'recovery','restore:v1:'||p.id::text))
                   FOR SHARE OF p,i")
                .bind(claim.attempt_id).bind(claim.work_id).bind(lease_token).bind(predecessor).bind(request.run_id)
                .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?)
        } else {
            sqlx::query_scalar::<_, Option<Value>>(
                "SELECT data->'native_tools' FROM public.work_attempts WHERE id=$1 AND work_id=$2
             AND lease_token=$3 AND status='CLAIMED' AND finished_at IS NULL
             AND data->'native_recovery_call'=to_jsonb($4::uuid)
             AND data#>>'{call_recovery,state}'='accepted' AND NOT data ?| ARRAY['native_wait','native_pending_effect'] FOR SHARE",
            )
            .bind(claim.attempt_id)
            .bind(claim.work_id)
            .bind(lease_token)
            .bind(predecessor)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?
        };
        let Some(proof) = proof else {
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
        if !matches!(snapshot.progress, RigProgress::Running)
            || json!(snapshot.history) != json!(request.history)
            || reads.len() > allowance
            || !snapshot.journal.calls().eq(reads.iter().map(|r| &r.call))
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
        let mut wire = advance_wire(
            &ToolTurn::restore(data["wire"].clone())?,
            reads.get(first..).ok_or(InferenceError::Forbidden)?,
        )?;
        wire.preserve_client_history = true;
        let chain = Chain {
            wire,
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
            let proof = checkpoint::stage(tx, claim, token, Kind::Tools, proof).await?;
            let changed = sqlx::query(
                "UPDATE public.work_attempts SET data=jsonb_set(data,'{native_tools}',$3::jsonb)
                 WHERE id=$1 AND lease_token=$2 AND status='CLAIMED' AND finished_at IS NULL",
            )
            .bind(current)
            .bind(token)
            .bind(proof)
            .execute(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
            if changed.rows_affected() != 1 {
                return Err(InferenceError::Forbidden);
            }
        }
        Ok(Some(turn))
    }
}
