//! Advisory input estimates only. Never reserve output tokens or change a request.
use rig_core::{
    completion::CompletionRequest,
    message::{AssistantContent, Message, ToolResultContent, UserContent},
};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Serialize)]
pub(super) struct ContextWarning {
    pub estimated_input_tokens: u64,
    pub context_length: u64,
}

impl ContextWarning {
    pub fn check(window: Option<i32>, estimate: impl FnOnce() -> u64) -> Option<Self> {
        let context_length = u64::try_from(window.filter(|n| *n > 0)?).ok()?;
        let estimated_input_tokens = estimate();
        (estimated_input_tokens > context_length).then_some(Self {
            estimated_input_tokens,
            context_length,
        })
    }
}

// Keep the same multilingual approximation as the Anthropic token count adapter.
fn units(value: &str) -> u64 {
    value.chars().map(|c| match c as u32 {
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff
        | 0x3040..=0x30ff | 0xac00..=0xd7af => 4,
        _ => 1,
    }).sum()
}

pub(super) fn tokens(value: &str) -> u64 {
    units(value).div_ceil(4)
}

// Count serialized arguments and schemas without allocating another copy.
pub(super) fn json_tokens(value: &impl Serialize) -> u64 {
    #[derive(Default)]
    struct Counter(u64);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += std::str::from_utf8(bytes).map_or(bytes.len() as u64, units);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let mut counter = Counter::default();
    let _ = serde_json::to_writer(&mut counter, value);
    counter.0.div_ceil(4)
}

fn message_tokens(message: &Message) -> u64 {
    match message {
        Message::System { content } => tokens(content),
        Message::User { content } => content.iter().map(|part| match part {
            UserContent::Text(text) => tokens(&text.text),
            UserContent::ToolResult(result) => result.content.iter().map(|part| match part {
                ToolResultContent::Text(text) => tokens(&text.text),
                ToolResultContent::Json { value } => json_tokens(value),
                ToolResultContent::Image(_) => 300,
            }).sum(),
            UserContent::Image(_) => 300,
            UserContent::Document(_) => 4096,
            _ => 0,
        }).sum(),
        Message::Assistant(assistant) => assistant.content.iter().map(|part| match part {
            AssistantContent::Text(text) => tokens(&text.text),
            AssistantContent::Reasoning(reasoning) => tokens(&reasoning.text),
            AssistantContent::ToolCall(call) => {
                5 + tokens(call.function.name.as_str()) + json_tokens(&call.function.arguments)
            }
            _ => 0,
        }).sum(),
    }
}

pub(super) fn completion(request: &CompletionRequest) -> u64 {
    let messages = request.chat_history.iter().map(|m| 4 + message_tokens(m)).sum::<u64>();
    let tools = request.tools.iter().map(|tool| {
        tokens(tool.name.as_str()) + tokens(&tool.description) + json_tokens(&tool.parameters)
    }).sum::<u64>();
    let schema = request.output_schema.as_ref().map(json_tokens)
        .or_else(|| {
            let params = request.additional_params.as_ref()?;
            params.get("response_format")
                .or_else(|| params.pointer("/text/format"))
                .map(json_tokens)
        })
        .unwrap_or_default();
    3 + messages + tools + schema
}

// The provider can replay signed or binary data. Count only known content
// blocks, never the serialized base64, signatures or opaque state.
pub(super) fn content(value: &Value) -> u64 {
    match value {
        Value::String(text) => tokens(text),
        Value::Array(items) => items.iter().map(content).sum(),
        Value::Object(_) => match value["type"].as_str() {
            Some("image" | "input_image") => 300,
            Some("document" | "input_file") => 4096,
            Some("tool_use") => 5 + content(&value["name"]) + json_tokens(&value["input"]),
            Some("function_call") => 5 + content(&value["name"]) + content(&value["arguments"]),
            Some("function_call_output") => content(&value["output"]),
            Some("thinking") => content(&value["thinking"]),
            Some("text" | "input_text" | "output_text") => content(&value["text"]),
            _ => content(&value["content"]),
        },
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::{completion::ToolDefinition, message::ToolName};
    use serde_json::json;

    #[test]
    fn only_a_known_exceeded_window_warns() {
        assert!(ContextWarning::check(None, || panic!("unknown window")).is_none());
        assert!(ContextWarning::check(Some(0), || panic!("unset window")).is_none());
        assert!(ContextWarning::check(Some(-1), || panic!("invalid window")).is_none());
        assert!(ContextWarning::check(Some(128), || 127).is_none());
        assert!(ContextWarning::check(Some(128), || 128).is_none());
        let warning = ContextWarning::check(Some(128), || 129).unwrap();
        assert_eq!(json!(warning), json!({"estimated_input_tokens":129,"context_length":128}));
    }

    #[test]
    fn input_includes_history_schemas_and_tool_results_but_not_binary_payloads() {
        let sample = "工具".repeat(200);
        let schema = json!({"description":sample});
        assert_eq!(tokens(&sample), 400);
        assert_eq!(json_tokens(&schema), tokens(&schema.to_string()));
        let request = CompletionRequest::new("go").preamble("test").messages([Message::user(sample.clone())]);
        let initial = completion(&request);
        assert_eq!(initial, 3 + 3 * 4 + 1 + 1 + 400);
        let responses = request.clone().additional_params(json!({"text":{"format":schema}}));
        assert_eq!(completion(&responses), initial + json_tokens(&schema));
        let request = request.tool(ToolDefinition::new(
            ToolName::new("lookup").unwrap(), "Tool", schema,
        ));
        assert!(completion(&request) > initial + 400);
        let reply = json!({"type":"tool_result","content":[
            {"type":"text","text":sample},
            {"type":"image","source":{"data":"A".repeat(32000)}}
        ]});
        assert_eq!(content(&reply), 400 + 300);
    }
}
