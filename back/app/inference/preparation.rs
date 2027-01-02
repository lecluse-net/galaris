//! Shared request preparation, bound by the server before dispatch.
use crate::app::inference::{
    contracts::{InferenceError, InferenceRequest, PromptMessage},
    model_admission::specialist::Specialty,
    structured_output::StructuredMode,
};
use crate::app::{inference::contact::Failure, inference::decision::DecisionQuestions};
use serde_json::Value;
use sqlx::PgConnection;

pub(crate) const WORK: &str = crate::modules::Prompts::WORK;
pub(crate) const CHAT: &str = crate::modules::Prompts::CHAT;
pub(crate) const VOICE: &str = crate::modules::Prompts::VOICE;

pub(crate) async fn render(
    db: &mut PgConnection,
    agent: impl Into<Option<i32>>,
    stage: &str,
    names: &[&str],
) -> Result<String, sqlx::Error> {
    crate::modules::Prompts::render(db, agent.into(), stage, names).await
}

pub(crate) trait PromptBuilder {
    const WORK: &'static str;
    const CHAT: &'static str;
    const VOICE: &'static str;
    async fn render(db: &mut PgConnection, agent: Option<i32>, stage: &str, names: &[&str]) -> Result<String, sqlx::Error>;

    fn structured(
        request: &mut InferenceRequest,
        key: &str,
        mode: StructuredMode,
        definition: &Value,
    );
    fn append_correction(
        request: &mut InferenceRequest,
        assistant: Option<PromptMessage>,
        feedback: String,
    );
    fn correction(
        text: &str,
        native: Option<&str>,
        details: &str,
    ) -> (Option<PromptMessage>, String);
    async fn transcript(tx: &mut PgConnection, stage: Specialty) -> Result<String, InferenceError>;
    async fn process(db: &mut PgConnection, agent: i32) -> Result<String, sqlx::Error>;
    fn decision(original: &str, serialized: &str) -> String;
    fn process_questions(prompt: &str) -> Option<DecisionQuestions>;
    fn contact_questions(
        instructions: &str,
        prompt: &Value,
        choices: &[String],
    ) -> Result<DecisionQuestions, Failure>;
    fn sample() -> Result<(&'static str, &'static str, DecisionQuestions), serde_json::Error>;
}
