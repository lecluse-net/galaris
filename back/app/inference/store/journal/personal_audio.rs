use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    AIResult, CallAccounting, CallAdmission, DetachedCall, InferenceAuthority, InferenceStore,
    StoreError, finish_call_in, insert_physical_call, validate_admission, validate_authority,
};
use crate::app::inference::model_admission::personal_audio::{AdmittedAudio, AudioKind, PRIORITY};
use crate::app::inference::store::files;
use crate::app::inference::contracts::InferenceError;

impl InferenceStore {
    pub(in crate::app::inference) async fn start_personal_audio_call_in<Driver: Sync>(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        authority: &InferenceAuthority,
        model: &AdmittedAudio<Driver>,
        trace: &Value,
        work: Option<super::specialist::avatar::WorkSource>,
    ) -> Result<DetachedCall, StoreError> {
        validate_authority(authority)?;
        if authority.authenticated_direct != work.is_none()
            || authority.requester_user_id != Some(model.requester)
            || work.is_some() && (model.agent_id.is_none() || !matches!(model.kind, AudioKind::Speech))
        {
            return Err(StoreError::Conflict("Invalid personal audio authority"));
        }
        let admission = CallAdmission {
            llm_id: model.llm_id,
            provider_id: model.provider_id,
            priority: PRIORITY,
            provider_name: &model.provider_name,
            provider_code: model.provider_code.as_deref(),
            model: &model.model,
            run_id: work.map(|source| source.run_id).unwrap_or_else(Uuid::new_v4),
            purpose: model.kind.purpose(),
            work_id: work.map(|source| source.work_id),
            work_attempt_id: work.map(|source| source.attempt_id),
            conversation_round_id: None,
            deep_session_id: None,
            deep_submission_id: None,
            agent_id: model.agent_id,
            codex: None,
        };
        validate_admission(&admission)?;
        let mut trace = trace.clone();
        if matches!(model.kind, AudioKind::Transcription) && model.agent_id.is_none() {
            trace["media_trace"] = Value::String("dictation".into());
        }
        let id = insert_physical_call(
            tx,
            work.map(|source| super::CallOwner::WorkTool(source.attempt_id))
                .unwrap_or(super::CallOwner::Standalone),
            authority,
            &trace,
            &admission,
            model.started_at,
            false,
        )
        .await?;
        sqlx::query("UPDATE public.llm_calls SET agent_run_id=NULL WHERE id=$1 AND work_id IS NULL")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        Ok(DetachedCall::new(id))
    }

    pub(in crate::app::inference) async fn settle_personal_audio_call(
        &self,
        call: &DetachedCall,
        kind: AudioKind,
        mut result: AIResult,
        mut accounting: CallAccounting,
        effective_model: Option<&str>,
        upstream_request_id: Option<&str>,
        cancelled: bool,
    ) -> Result<(), StoreError> {
        let mut tx = self
            .detached_settlement(call, Some(kind.purpose()), &result, &accounting)
            .await?;
        let matched = sqlx::query(
            "UPDATE public.llm_calls SET effective_model=COALESCE($2,effective_model),
            upstream_request_id=$3 WHERE id=$1 AND purpose=$4",
        )
        .bind(call.id())
        .bind(effective_model.filter(|name| name.chars().count() <= 300 && !name.is_empty()))
        .bind(upstream_request_id)
        .bind(kind.purpose())
        .execute(&mut *tx)
        .await?;
        if matched.rows_affected() != 1 {
            return Err(StoreError::Conflict("Invalid personal audio call permit"));
        }
        // Chat dictation already discarded the transcript. A direct, personal
        // transcript is visible in the inspector until the trace expires.
        let mut failure = None;
        if matches!(kind, AudioKind::Transcription) && !result.result.is_empty() {
            files::lock_admission(&mut tx, call.id()).await?;
            let text = Value::String(std::mem::take(&mut result.result));
            match files::write_blob(call.id(), &text).await {
                Ok(reference) => {
                    result.metadata.insert("transcription_ref".into(), reference);
                }
                Err(error) => {
                    // Settle metering and release the permit even on a full disk.
                    result.fail(InferenceError::Storage);
                    accounting.finish_reason = Some("storage".into());
                    failure = Some(error);
                }
            }
        }
        finish_call_in(&mut tx, None, call.id(), &result, accounting, cancelled).await?;
        tx.commit().await?;
        failure.map_or(Ok(()), Err)
    }
}
