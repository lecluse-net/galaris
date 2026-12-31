//! Shared request preparation, bound by the server before dispatch.
use crate::app::inference::{
    contracts::{InferenceError, InferenceRequest, PromptMessage},
    model_admission::specialist::Specialty,
    structured_output::StructuredMode,
};
use crate::app::{contact::acquisition::Failure, inference::decision::DecisionQuestions};
use serde_json::Value;
use sqlx::PgConnection;

pub(crate) trait PromptBuilder {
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
