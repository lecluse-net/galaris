use rig_core::message::{AssistantContent, Message, ToolResultContent};

use crate::app::inference::contracts::{InferenceError, PromptMessage, PromptRole};

pub(super) fn encode(history: Vec<PromptMessage>) -> Result<Vec<Message>, InferenceError> {
    let mut messages = Vec::with_capacity(history.len());
    for entry in history {
        let message = match entry.role {
            PromptRole::User => Message::user(entry.content),
            PromptRole::Assistant | PromptRole::AssistantPrefill => {
                Message::assistant(entry.content)
            }
            PromptRole::OutputRetryAssistant => {
                let message = serde_json::from_str::<Message>(&entry.content).map_err(|_| {
                    InferenceError::InvalidRequest(
                        "Invalid structured output correction transcript.",
                    )
                })?;
                if !matches!(message, Message::Assistant(_)) {
                    return Err(InferenceError::InvalidRequest(
                        "A structured output correction requires an assistant response.",
                    ));
                }
                message
            }
            PromptRole::OutputRetryFeedback => feedback(messages.last(), entry.content),
        };
        messages.push(message);
    }
    Ok(messages)
}

fn feedback(assistant: Option<&Message>, text: String) -> Message {
    let Some(Message::Assistant(assistant)) = assistant else {
        return Message::user(text);
    };
    let answers = assistant
        .content
        .iter()
        .filter_map(|block| {
            let AssistantContent::ToolCall(call) = block else {
                return None;
            };
            let mut answer = call.result(vec![ToolResultContent::text(text.clone())]);
            answer.is_error = true;
            Some(answer)
        })
        .collect::<Vec<_>>();
    if answers.is_empty() {
        Message::user(text)
    } else {
        Message::tool_results(answers)
    }
}
