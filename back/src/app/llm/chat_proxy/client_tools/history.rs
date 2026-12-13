//! Translate only the part after the first real user prompt which needs
//! function messages. Keep provider metadata and internal tool IDs out.
use super::*;
use rig_core::message::{AssistantContent, AssistantMessage, Message, ToolName, ToolResultContent};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Deserialize)]
#[serde(tag = "role", rename_all = "snake_case", deny_unknown_fields)]
enum Entry {
    Assistant {
        content: Option<super::super::TextContent>,
        tool_calls: Option<Vec<Call>>,
    },
    Tool {
        tool_call_id: String,
        content: super::super::TextContent,
    },
    User {
        content: super::super::TextContent,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    function: Invocation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    name: String,
    arguments: String,
}

pub(crate) fn boundary(messages: &[Value]) -> Option<usize> {
    messages.iter().position(|m| !m["tool_calls"].is_null())
}

pub(super) fn parse(messages: &[Value]) -> Result<Vec<Arc<Message>>, InferenceError> {
    let Some(offset) = boundary(messages) else {
        return Ok(Vec::new());
    };
    let invalid = || InferenceError::InvalidRequest("Invalid client function history");
    let mut entries = messages[offset..]
        .iter()
        .map(|message| serde_json::from_value::<Entry>(message.clone()).map_err(|_| invalid()));
    let mut known = HashSet::new();
    let mut history = Vec::new();
    while let Some(entry) = entries.next() {
        match entry? {
            Entry::User { content } => history.push(Arc::new(Message::user(content.into_text()))),
            Entry::Assistant {
                content: Some(content),
                tool_calls: None,
            } => history.push(Arc::new(Message::assistant(content.into_text()))),
            Entry::Assistant {
                content,
                tool_calls: Some(calls),
            } if (1..=128).contains(&calls.len()) => {
                let mut answers = HashMap::new();
                for _ in 0..calls.len() {
                    let Some(Ok(Entry::Tool {
                        tool_call_id,
                        content,
                    })) = entries.next()
                    else {
                        return Err(invalid());
                    };
                    if answers.insert(tool_call_id, content.into_text()).is_some() {
                        return Err(invalid());
                    }
                }
                let mut blocks = Vec::new();
                if let Some(text) = content
                    .map(|value| value.into_text())
                    .filter(|text| !text.is_empty())
                {
                    blocks.push(AssistantContent::text(text));
                }
                let mut results = Vec::new();
                for Call {
                    id,
                    kind,
                    function: Invocation { name, arguments },
                } in calls
                {
                    if kind != "function"
                        || !valid_id(&id)
                        || !valid_name(&name)
                        || !known.insert(id.clone())
                    {
                        return Err(invalid());
                    }
                    let result = answers.remove(&id).ok_or_else(invalid)?;
                    let name = ToolName::new(name).map_err(|_| invalid())?;
                    let args: Value = serde_json::from_str(&arguments).map_err(|_| invalid())?;
                    if !args.is_object() {
                        return Err(invalid());
                    }
                    let block = AssistantContent::tool_call(id, name, args);
                    let AssistantContent::ToolCall(call) = &block else {
                        return Err(invalid());
                    };
                    results.push(call.result(vec![ToolResultContent::text(result)]));
                    blocks.push(block);
                }
                history.push(Arc::new(Message::Assistant(AssistantMessage::new(blocks))));
                history.push(Arc::new(Message::tool_results(results)));
            }
            _ => return Err(invalid()),
        }
    }
    if !matches!(
        history.last().map(AsRef::as_ref),
        Some(Message::User { .. })
    ) {
        return Err(invalid());
    }
    Ok(history)
}
