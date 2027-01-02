use crate::{app::connection, core::params};
use sqlx::PgConnection;

pub(crate) const WORK: &str = "ai.executor-system-prompt";
pub(crate) const CHAT: &str = "ai.conversation-executor-system-prompt";
pub(crate) const VOICE: &str = "ai.voice-executor-system-prompt";

pub(crate) async fn render(
    db: &mut PgConnection,
    agent: impl Into<Option<i32>>,
    stage: &str,
    names: &[&str],
) -> Result<String, sqlx::Error> {
    let source = params::prompts_in(db, names).await?;
    let services = match agent.into() {
        Some(agent) if source.contains("{{#if service:") => {
            connection::runtime::active_service_codes(db, agent).await?
        }
        _ => Vec::new(),
    };
    let text = params::prompt::render(&source, stage, &services);
    Ok(text.trim().to_owned())
}

use crate::app::inference::{
    contracts::{InferenceError, InferenceRequest, PromptMessage},
    model_admission::specialist::Specialty,
    structured_output::StructuredMode,
};
use crate::app::inference::{
    contracts::{Output, PromptRole},
    preparation::PromptBuilder,
};
use crate::app::{contact::acquisition::Failure, inference::decision::DecisionQuestions};
use serde_json::{Value, json};


impl PromptBuilder for crate::modules::Prompts {
    const WORK: &'static str = WORK;
    const CHAT: &'static str = CHAT;
    const VOICE: &'static str = VOICE;

    async fn render(db: &mut PgConnection, agent: Option<i32>, stage: &str, names: &[&str]) -> Result<String, sqlx::Error> {
        render(db, agent, stage, names).await
    }

    fn structured(
        request: &mut InferenceRequest,
        key: &str,
        mode: StructuredMode,
        definition: &Value,
    ) {
        let mut schema = definition.clone();
        strip_titles(&mut schema);
        // Keep frozen schema identities intact while exposing only the dispatch constraints.
        if key.starts_with("galaris.dispatcher.") {
            for field in schema["properties"]
                .as_object_mut()
                .into_iter()
                .flat_map(|p| p.values_mut())
            {
                if let Some(fields) = field.as_object_mut() {
                    fields.remove("description");
                }
            }
        }
        request.output = match mode {
            StructuredMode::Tool => Output::ToolJson {
                name: "final_result".to_owned(),
                schema,
            },
            StructuredMode::Prompted => {
                schema["title"] = definition["title"].clone();
                if !request.system_prompt.is_empty() {
                    request.system_prompt.push_str("\n\n");
                }
                request
                    .system_prompt
                    .push_str(&format!("Output JSON schema:\n{schema}"));
                Output::Text
            }
        };
    }

    fn append_correction(
        request: &mut InferenceRequest,
        assistant: Option<PromptMessage>,
        feedback: String,
    ) {
        let continuing = request.history.last().is_some_and(|message| {
            matches!(
                message.role,
                PromptRole::OutputRetryFeedback | PromptRole::AssistantPrefill
            )
        });
        if !continuing {
            request.history.push(PromptMessage {
                role: PromptRole::User,
                content: request.prompt.clone(),
            });
        }
        request.history.extend(assistant);
        request.history.push(PromptMessage {
            role: PromptRole::OutputRetryFeedback,
            content: feedback,
        });
    }

    fn correction(
        text: &str,
        native: Option<&str>,
        details: &str,
    ) -> (Option<PromptMessage>, String) {
        let assistant = native
            .map(|content| PromptMessage {
                role: PromptRole::OutputRetryAssistant,
                content: content.to_owned(),
            })
            .or_else(|| {
                (!text.trim().is_empty()).then(|| PromptMessage {
                    role: PromptRole::Assistant,
                    content: text.to_owned(),
                })
            });
        let feedback = format!("<validation_errors>\n{}\n</validation_errors>", details);
        (assistant, feedback)
    }

    async fn transcript(tx: &mut PgConnection, stage: Specialty) -> Result<String, InferenceError> {
        let param = match stage {
            Specialty::AudioSegment => "audio.summary-meeting-segment-system-prompt",
            Specialty::AudioFinal => "audio.summary-meeting-final-system-prompt",
            _ => return Err(InferenceError::Forbidden),
        };
        let values = crate::core::params::lock_stored_values(tx, &[param])
            .await
            .map_err(|_| InferenceError::Storage)?;
        Ok(values
            .get(param)
            .and_then(|v| v.as_deref())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| crate::core::params::prompt_default(param))
            .ok_or(InferenceError::Forbidden)?
            .to_owned())
    }

    async fn process(db: &mut PgConnection, agent: i32) -> Result<String, sqlx::Error> {
        render(db, agent, "process-activity", &[WORK]).await
    }

    fn decision(original: &str, serialized: &str) -> String {
        format!("{original}\n\nDecision questions (JSON):\n{serialized}")
    }
    fn process_questions(prompt: &str) -> Option<DecisionQuestions> {
        let (instructions, _) = prompt.rsplit_once("\n\nProcess activity contract (JSON):\n")?;
        let criteria = case_criteria(prompt).unwrap_or_else(|| {
            json!({
                "true":"The condition is satisfied by the supplied process data.",
                "false":"The condition is not satisfied by the supplied process data."
            })
        });
        serde_json::from_value(
            json!({"decision":{"instructions":instructions,"criteria":criteria}}),
        )
        .ok()
    }
    fn contact_questions(
        instructions: &str,
        prompt: &Value,
        choices: &[String],
    ) -> Result<DecisionQuestions, Failure> {
        let mut criteria = json!({"create":"Create a new named contact.","ignore":"No valid coordinate asserted.",
            "unresolved":"Insufficient evidence of ownership or platform."});
        for item in prompt["contacts"].as_array().ok_or(Failure::Invalid)? {
            let key = item["id"].as_str().ok_or(Failure::Invalid)?;
            if !choices.iter().any(|choice| choice == key) {
                return Err(Failure::Invalid);
            }
            criteria[key] = json!(format!(
                "Enrich this exact contact: {}.",
                item["name"].as_str().unwrap_or_default()
            ));
        }
        let questions: DecisionQuestions = serde_json::from_value(json!({"owner":{
            "instructions":instructions,"criteria":criteria
        }}))?;
        Ok(questions)
    }
    fn sample() -> Result<(&'static str, &'static str, DecisionQuestions), serde_json::Error> {
        let questions = serde_json::from_value(json!({
            "color": {"type":"choice", "instructions":"Choose the stated color.",
                      "criteria":{"blue":"Blue","red":"Red"}}
        }))?;
        Ok(("Read the sample.", "The color is blue.", questions))
    }
}

fn case_criteria(prompt: &str) -> Option<Value> {
    let (_, contract) = prompt.rsplit_once("\n\nProcess activity contract (JSON):\n")?;
    let mut contract: Value = serde_json::from_str(contract).ok()?;
    Some(
        contract
            .get_mut("control_result")?
            .get_mut("criteria")?
            .take(),
    )
}

fn strip_titles(schema: &mut Value) {
    let Some(schema) = schema.as_object_mut() else {
        return;
    };
    schema.remove("title");
    for key in ["properties", "$defs"] {
        if let Some(children) = schema.get_mut(key).and_then(Value::as_object_mut) {
            for child in children.values_mut() {
                strip_titles(child);
            }
        }
    }
    for key in ["additionalProperties", "items"] {
        if let Some(child) = schema.get_mut(key) {
            strip_titles(child);
        }
    }
    if let Some(options) = schema.get_mut("anyOf").and_then(Value::as_array_mut) {
        options.iter_mut().for_each(strip_titles);
    }
}
