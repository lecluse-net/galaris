//! Assemble instructions under the same locks as the physical call admission.
use super::{native_skills, tools};
use crate::app::{
    inference::{contracts::InferenceRequest, model_admission::AdmissionError, store::StoreError},
    memory::round_context::Embedding,
    skill::runtime::EagerCatalogue,
};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) struct TurnPrompt<'a> {
    pub agent_id: Option<i32>,
    pub round_id: Option<Uuid>,
    pub memory_requester: Option<i32>,
    pub tools: Option<&'a tools::Turn>,
}

impl TurnPrompt<'_> {
    pub async fn prepare(
        self,
        transaction: &mut Transaction<'_, Postgres>,
        catalogue: Option<EagerCatalogue>,
        request: &InferenceRequest,
        embedding: Option<&Embedding>,
        recovering: bool,
    ) -> Result<(Option<String>, Option<Value>), StoreError> {
        let mut instructions = None;
        let mut trace = None;
        if let (Some(catalogue), Some(agent)) = (catalogue, self.agent_id) {
            let mut prompt =
                native_skills::project(catalogue, transaction, agent, &request.system_prompt)
                    .await
                    .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            if let Some(turn) = self.tools
                && turn.tool_calls() == 0
            {
                let hints = turn.message_context(transaction, &request.prompt).await?;
                if !hints.is_empty() {
                    hints.append(prompt.get_or_insert_with(|| request.system_prompt.clone()));
                }
            }
            instructions = prompt;
        }
        if let Some(skill) = self.tools.and_then(tools::Turn::desktop_skill) {
            let prompt = instructions.get_or_insert_with(|| request.system_prompt.clone());
            prompt.push_str("\n\n");
            prompt.push_str(skill);
        }
        if let (Some(agent), Some(user), Some(round)) =
            (self.agent_id, self.memory_requester, self.round_id)
        {
            let context = Box::pin(crate::app::memory::round_context::recall(
                transaction,
                agent,
                user,
                round,
                &request.prompt,
                embedding,
            ))
            .await?;
            if !context.prompt.is_empty() {
                instructions
                    .get_or_insert_with(|| request.system_prompt.clone())
                    .push_str(&context.prompt);
            }
            trace = Some(context.trace);
        }
        if recovering {
            let prompt = instructions.get_or_insert_with(|| request.system_prompt.clone());
            prompt.push_str("\n\nRecovery context: previous generation interrupted by the user.");
        }

        Ok((instructions, trace))
    }
}
