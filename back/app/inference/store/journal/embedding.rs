use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    CallAccounting, CallAdmission, DetachedCall, InferenceAuthority, InferenceStore, StoreError,
    finish_call_in, insert_physical_call, validate_authority,
};
use crate::app::{
    inference::contracts::AIResult,
    inference::{
        embedding::EmbeddingReceipt,
        model_admission::embedding::{AdmittedEmbedding, PRIORITY},
    },
};

const PURPOSE: &str = "profile.embedding";

impl InferenceStore {
    /// The caller holds the profile and provider locks and has reserved
    /// the authenticated requester's physical budget in this transaction.
    pub(in crate::app::inference) async fn start_embedding_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        authority: &InferenceAuthority,
        model: &AdmittedEmbedding,
        selector: &str,
        trace: &Value,
    ) -> Result<DetachedCall, StoreError> {
        validate_authority(authority)?;
        let agent_id = if authority.source_kind.as_deref() == Some("file_search") {
            authority
                .source_id
                .as_deref()
                .and_then(|id| id.parse::<i32>().ok())
                .filter(|id| *id > 0)
        } else {
            None
        };
        if authority.requester_user_id != Some(model.requester())
            || (!authority.authenticated_direct && agent_id.is_none())
        {
            return Err(StoreError::Conflict("Invalid embedding request authority"));
        }
        let admission = CallAdmission {
            llm_id: model.llm_id,
            provider_id: model.provider_id,
            priority: PRIORITY,
            provider_name: &model.provider_name,
            provider_code: model.provider_code.as_deref(),
            model: selector,
            run_id: Uuid::new_v4(),
            work_id: None,
            work_attempt_id: None,
            conversation_round_id: None,
            deep_session_id: None,
            deep_submission_id: None,
            agent_id,
            purpose: PURPOSE,
            codex: None,
        };
        let id = insert_physical_call(
            transaction,
            super::CallOwner::Standalone,
            authority,
            trace,
            &admission,
            model.started_at,
            false,
        )
        .await?;
        sqlx::query("UPDATE llm_calls SET agent_run_id=NULL,effective_model=$2 WHERE id=$1")
            .bind(id)
            .bind(&model.model)
            .execute(&mut **transaction)
            .await?;
        Ok(DetachedCall::new(id))
    }

    pub(in crate::app::inference) async fn settle_embedding_call(
        &self,
        call: &DetachedCall,
        result: &AIResult,
        accounting: CallAccounting,
        receipt: Option<&EmbeddingReceipt>,
        cancelled: bool,
    ) -> Result<(), StoreError> {
        let mut transaction = self
            .detached_settlement(call, Some(PURPOSE), result, &accounting)
            .await?;
        let claimed = sqlx::query(
            "UPDATE llm_calls SET effective_model=COALESCE($2,effective_model),
                 upstream_request_id=$3 WHERE id=$1 AND purpose=$4",
        )
        .bind(call.id())
        .bind(
            receipt
                .map(|receipt| receipt.model.as_str())
                .filter(|name| valid_reference(name)),
        )
        .bind(
            receipt
                .and_then(|receipt| receipt.upstream_request_id.as_deref())
                .filter(|id| valid_reference(id)),
        )
        .bind(PURPOSE)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if claimed != 1 {
            return Err(StoreError::Conflict("Invalid embedding call permit"));
        }
        finish_call_in(
            &mut transaction,
            None,
            call.id(),
            result,
            accounting,
            cancelled,
        )
        .await?;
        if let Some(total) = receipt.and_then(|receipt| receipt.total_tokens) {
            sqlx::query("UPDATE llm_calls SET total_tokens=$2 WHERE id=$1")
                .bind(call.id())
                .bind(total)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

fn valid_reference(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 300 && !value.chars().any(char::is_control)
}
