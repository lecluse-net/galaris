//! Private transcript synthesis. Only token and cost evidence reaches the
//! physical journal. Source and generated text stay in the owner’s media path.
use super::{Model, Specialty};
use crate::app::{
    harness::{
        contracts::{
            AIResult, InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
        },
        inference::{InferenceFacade, PhysicalAgentEvent},
    },
    llm::{
        rig::{RigDriver, RigProtocol, RigProviderSettings},
        store::specialist as journal,
        worker::account_physical,
    },
};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

impl Model {
    pub(crate) async fn summarize_transcript(
        &self,
        mut tx: Transaction<'static, Postgres>,
        pool: PgPool,
        owner: i32,
        agent: i32,
        stage: Specialty,
        identity: &str,
        prompt: String,
        cancel: CancellationToken,
    ) -> Result<String, InferenceError> {
        let param = match stage {
            Specialty::AudioSegment => "audio.summary-meeting-segment-system-prompt",
            Specialty::AudioFinal => "audio.summary-meeting-final-system-prompt",
            _ => return Err(InferenceError::Forbidden),
        };
        let values = crate::core::params::lock_stored_values(&mut tx, &[param])
            .await
            .map_err(|_| InferenceError::Storage)?;
        let system = values
            .get(param)
            .and_then(|v| v.as_deref())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| crate::core::params::prompt_default(param))
            .ok_or(InferenceError::Forbidden)?
            .to_owned();
        let model = &self.binding;
        let driver = RigDriver::new(RigProviderSettings {
            protocol: RigProtocol::for_provider(
                "openai_compatible",
                (model.provider_code != "openai_compatible")
                    .then_some(model.provider_code.as_str()),
            )?,
            model: model.model.clone(),
            base_url: model.provider_base_url.clone(),
            api_key: self.credential.clone(),
        })?;
        let request = InferenceRequest {
            run_id: Uuid::new_v4(),
            llm_id: model.llm_id,
            origin: InferenceOrigin::Standalone,
            purpose: stage.purpose().into(),
            output: Output::Text,
            parameters: ModelParameters {
                temperature: Some(if stage == Specialty::AudioSegment {
                    0.
                } else {
                    0.1
                }),
                max_output_tokens: Some(2500),
                ..Default::default()
            },
            prompt,
            system_prompt: system,
            history: vec![],
            deadline_seconds: Some(120.),
        };
        InferenceFacade::validate(&request)?;
        driver.validate_request(&request)?;
        let proof = hex::encode(Sha256::digest(format!("{identity}:{}", request.prompt)));
        let call = journal::reserve_analysis(&mut tx, owner, agent, stage, self, &proof, None)
            .await
            .map_err(|_| InferenceError::Forbidden)?;
        let pricing = self.pricing;
        tokio::spawn(async move {
            tx.commit().await.map_err(|_| InferenceError::Storage)?;
            let physical = driver.physical_call_for(call);
            let mut events = InferenceFacade::physical_stream(&physical, request, cancel.clone());
            let mut result = loop {
                match events.next().await {
                    Some(PhysicalAgentEvent::Message { .. }) => (),
                    Some(PhysicalAgentEvent::Result { result, .. }) => break *result,
                    None => {
                        let mut empty = AIResult::from_prompts(String::new(), String::new());
                        empty.success = false;
                        break empty;
                    }
                }
            };
            if let Some(usage) = physical.partial_failure().and_then(|p| p.usage) {
                result.usage = usage
            }
            let accounting = account_physical(&mut result, pricing, false);
            let mut evidence = AIResult::from_prompts(String::new(), String::new());
            evidence.success = result.success;
            evidence.usage = result.usage;
            evidence.cost = result.cost;
            let mut write = pool.begin().await.map_err(|_| InferenceError::Storage)?;
            journal::settle_transcript(
                &mut write,
                call,
                agent,
                stage,
                &evidence,
                accounting,
                cancel.is_cancelled() && !result.success,
            )
            .await
            .map_err(|_| InferenceError::Storage)?;
            write.commit().await.map_err(|_| InferenceError::Storage)?;
            if cancel.is_cancelled() {
                return Err(InferenceError::Cancelled);
            }
            if !result.success || result.result.trim().is_empty() {
                return Err(InferenceError::InvalidOutput("Missing transcript summary."));
            }
            Ok(result.result.trim().to_owned())
        })
        .await
        .map_err(|_| InferenceError::Storage)?
    }
}
