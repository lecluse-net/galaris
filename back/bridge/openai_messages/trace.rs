//! Remote telemetry is evidence only. Never import authorization, local
//! producer identity or pending tool calls from the remote runtime.
use super::{AIMessage, ExecutionPolicy, Value};
use crate::app::inference::contracts::{MessageType, StreamMode};

#[derive(Default)]
pub(super) struct Trace {
    pub messages: Vec<AIMessage>,
    pub length_limited: bool,
    pub native_session: Option<String>,
    pub terminal: Option<Value>,
    bytes: u64,
}

impl Trace {
    pub fn append(&mut self, raw: Value, policy: &ExecutionPolicy) -> Option<()> {
        let size = serde_json::to_vec(&raw).ok()?.len() as u64;
        self.bytes = self.bytes.checked_add(size)?;
        if self.terminal.is_some()
            || size > policy.max_message_bytes
            || self.bytes > policy.max_result_bytes
        {
            return None;
        }
        let mut message: AIMessage = serde_json::from_value(raw).ok()?;
        if !matches!(message.message_type, MessageType::Tool | MessageType::Text)
            || message.cost < 0.
            || message.execution_time < 0.
        {
            return None;
        }
        if let Some(name) = &mut message.tool_name {
            for prefix in ["mcp__galaris__", "mcp_galaris_"] {
                if let Some(code) = name.strip_prefix(prefix) {
                    *name = code.to_owned();
                    break;
                }
            }
        }
        if let Some(last) = self.messages.last_mut()
            && last.stream_complete != Some(true)
            && message.stream_id.as_deref().is_some_and(|s| !s.is_empty())
            && last.stream_id == message.stream_id
            && last.message_type == message.message_type
            && last.tool_name == message.tool_name
            && last.tool_call_external_id == message.tool_call_external_id
        {
            if message.stream_mode == StreamMode::Snapshot {
                last.content = message.content
            } else {
                last.content.push_str(&message.content)
            }
            if last.content.len() as u64 > policy.max_message_bytes {
                return None;
            }
            last.execution_time += message.execution_time;
            last.cost += message.cost;
            last.success &= message.success;
            last.stream_complete = message.stream_complete;
            if message.tool_result.is_some() {
                last.tool_result = message.tool_result;
            }
        } else {
            self.messages.push(message);
        }
        Some(())
    }
    pub fn conclude(&mut self, mut value: Value, policy: &ExecutionPolicy) -> Option<()> {
        if !value.is_object()
            || self.terminal.is_some()
            || !matches!(value.get("success"), None | Some(Value::Bool(true)))
            || !value["error"].is_null()
        {
            return None;
        }
        if !value["messages"].is_null() {
            for item in value["messages"].as_array_mut()? {
                self.append(item.take(), policy)?;
            }
        }
        self.terminal = Some(value);
        Some(())
    }
}
