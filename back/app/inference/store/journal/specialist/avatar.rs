//! Physical LLM calls for browser or delegated portraits.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::super::{DetachedCall, InferenceStore, verify_detached_permit};
use super::{
    AIResult, CallAccounting, CallAdmission, InferenceAuthority, PRIORITY, SpecialistError,
    Specialty, StoreError, finish_call_in, insert_physical_call, validate_admission,
    validate_authority,
};
use crate::app::inference::contracts::{Usage, UsageQuality};
use crate::app::inference::model_admission::{TokenPricing, specialist::avatar::AvatarModel};
use crate::app::inference::store::files;

#[derive(Clone, Copy)]
pub(crate) struct WorkSource {
    pub work_id: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
}

pub(crate) struct Call {
    work: Option<WorkSource>,
    id: Uuid,
    agent: i32,
    requester: i32,
    pricing: TokenPricing,
}

/// Caller holds the authenticating session and target Agent locks in this transaction.
pub(crate) async fn begin_in(
    tx: &mut Transaction<'_, Postgres>,
    model: &AvatarModel,
    agent: i32,
    mut trace: Value,
    prompt: &str,
    work: Option<WorkSource>,
) -> Result<Call, SpecialistError> {
    let agent = model.delegated_agent().unwrap_or(agent);
    let authority = InferenceAuthority {
        requester_user_id: Some(model.requester()),
        authenticated_direct: model.delegated_agent().is_none(),
        ..Default::default()
    };
    validate_authority(&authority)?;
    let binding = model.binding();
    let admission = CallAdmission {
        llm_id: binding.llm_id,
        provider_id: binding.provider_id,
        priority: PRIORITY,
        provider_name: model.provider_name(),
        provider_code: Some(&binding.provider_code),
        model: &model.model_code,
        run_id: work.map(|s| s.run_id).unwrap_or_else(Uuid::new_v4),
        work_id: work.map(|s| s.work_id),
        work_attempt_id: work.map(|s| s.attempt_id),
        conversation_round_id: None,
        deep_session_id: None,
        deep_submission_id: None,
        agent_id: Some(agent),
        purpose: Specialty::ImageGenerate.purpose(),
        codex: None,
    };
    validate_admission(&admission)?;
    let started = model
        .reserve(tx)
        .await
        .map_err(SpecialistError::Admission)?;
    // The prompt also constitutes the single history entry. Commit one
    // reference, then reconstruct both fields only for authorized readers.
    let text = Value::String(prompt.to_owned());
    trace["media_trace"] = json!("portrait");
    trace["prompt_ref"] = json!({"run_file":hex::encode(Sha256::digest(text.to_string()))});
    let id = insert_physical_call(
        tx,
        work.map(|s| super::super::CallOwner::WorkTool(s.attempt_id))
            .unwrap_or(super::super::CallOwner::Standalone),
        &authority,
        &trace,
        &admission,
        started,
        false,
    )
    .await?;
    files::lock_admission(tx, id).await?;
    if files::write_blob(id, &text).await? != trace["prompt_ref"] {
        return Err(StoreError::storage().into());
    }
    sqlx::query("UPDATE public.llm_calls SET agent_run_id=CASE WHEN work_id IS NULL THEN NULL ELSE agent_run_id END,effective_model=$2 WHERE id=$1")
        .bind(id)
        .bind(&binding.model)
        .execute(&mut **tx)
        .await?;
    Ok(Call {
        work,
        id,
        agent,
        requester: model.requester(),
        pricing: model.pricing,
    })
}

pub(crate) enum Outcome<'a> {
    Completed {
        usage: &'a Value,
        upstream_request_id: Option<&'a str>,
        dimensions: (u32, u32),
    },
    Rejected,
    ResolutionRejected,
    Unknown,
    InvalidOutput,
    Cancelled,
}

impl Call {
    pub(crate) async fn renew(&self, pool: &PgPool) -> Result<(), StoreError> {
        InferenceStore::new(pool.clone())
            .renew_detached_call(&DetachedCall::new(self.id))
            .await
    }

    pub(crate) async fn settle(
        self,
        pool: &PgPool,
        outcome: Outcome<'_>,
    ) -> Result<(), StoreError> {
        let purpose = Specialty::ImageGenerate.purpose();
        let mut tx = pool.begin().await?;
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM public.llm_calls WHERE id=$1 AND purpose=$2
             AND agent_id=$3 AND requester_user_id=$4 AND work_id IS NOT DISTINCT FROM $5
             AND media_generation_id IS NULL AND inference_attempt_id IS NULL
             AND agent_run_id IS NOT DISTINCT FROM $6 AND work_attempt_id IS NOT DISTINCT FROM $7 FOR UPDATE",
        )
        .bind(self.id)
        .bind(purpose)
        .bind(self.agent)
        .bind(self.requester)
        .bind(self.work.map(|s|s.work_id)).bind(self.work.map(|s|s.run_id)).bind(self.work.map(|s|s.attempt_id))
        .fetch_optional(&mut *tx)
        .await?;
        if status.as_deref() != Some("running") {
            return Err(StoreError::Conflict(
                "Invalid avatar generation call permit",
            ));
        }
        verify_detached_permit(&mut tx, self.id).await?;
        let mut result: AIResult =
            serde_json::from_value(json!({"prompt":"","structured_output":null,"success":false}))
                .map_err(|_| StoreError::InvalidRequest("Invalid avatar generation result"))?;
        let mut request_id = None;
        let mut provider_cost = None;
        let cancelled = matches!(outcome, Outcome::Cancelled);
        let reason = match outcome {
            Outcome::Completed {
                usage,
                upstream_request_id,
                dimensions,
            } => {
                result.success = true;
                result.usage = image_usage(usage);
                result.result = format!(
                    "Image generated natively at {}x{} pixels.",
                    dimensions.0, dimensions.1
                );
                request_id = upstream_request_id;
                provider_cost = usage["cost"]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0);
                "stop"
            }
            Outcome::Rejected => "provider_rejected",
            Outcome::ResolutionRejected => "resolution_rejected",
            Outcome::Unknown => "submission_unknown",
            Outcome::InvalidOutput => "invalid_image",
            Outcome::Cancelled => "cancelled",
        };
        if !result.success {
            result.metadata.insert("error".into(), json!(reason));
        }
        result.usage.requests = 1;
        let evidence = if let Some(cost) = provider_cost {
            json!({"version":"llm-cost/v1","currency":"USD","source":"provider","amount":cost})
        } else {
            self.pricing.evidence(&result.usage)
        };
        let priced =
            result.usage.token_quality != UsageQuality::Unknown && evidence["source"] == "pricing";
        let inference_cost = provider_cost
            .or_else(|| priced.then(|| self.pricing.cost(&result.usage)).flatten())
            .unwrap_or_default();
        let cost = self.pricing.charge(inference_cost);
        result.usage.cost = cost;
        result.usage.cost_quality = if self.pricing.is_subscription || provider_cost.is_some() {
            UsageQuality::Exact
        } else if priced {
            UsageQuality::Estimated
        } else {
            UsageQuality::Unknown
        };
        if let Some(request_id) = request_id.filter(|value| {
            !value.trim().is_empty() && value.len() <= 255 && !value.chars().any(char::is_control)
        }) {
            sqlx::query("UPDATE public.llm_calls SET upstream_request_id=$2 WHERE id=$1")
                .bind(self.id)
                .bind(request_id)
                .execute(&mut *tx)
                .await?;
        }
        finish_call_in(
            &mut tx,
            None,
            self.id,
            &result,
            CallAccounting {
                upstream_request_id: None,
                cost,
                inference_cost,
                cost_estimated: provider_cost.is_none(),
                is_subscription: self.pricing.is_subscription,
                finish_reason: Some(reason.into()),
                cost_evidence: Some(evidence),
            },
            cancelled,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

fn image_usage(payload: &Value) -> Usage {
    let read = |object: &Value, options: &[&str]| {
        options.iter().find_map(|key| {
            object[key]
                .as_u64()
                .filter(|count| *count <= i32::MAX as u64 / 2)
        })
    };
    let input = read(
        payload,
        &["input_tokens", "prompt_tokens", "promptTokenCount"],
    );
    let output = read(
        payload,
        &["output_tokens", "completion_tokens", "candidatesTokenCount"],
    );
    let cache_read = read(&payload["prompt_tokens_details"], &["cached_tokens"])
        .or_else(|| read(&payload["input_tokens_details"], &["cached_tokens"]))
        .or_else(|| read(payload, &["cachedContentTokenCount"]))
        .unwrap_or_default()
        .min(input.unwrap_or_default());
    Usage {
        input_tokens: input.unwrap_or_default(),
        output_tokens: output.unwrap_or_default(),
        cache_read_tokens: cache_read,
        token_quality: match (input, output) {
            (Some(_), Some(_)) => UsageQuality::Exact,
            (None, None) => UsageQuality::Unknown,
            _ => UsageQuality::Partial,
        },
        ..Default::default()
    }
}
