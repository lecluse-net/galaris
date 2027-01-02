//! Rig owns the provider transcript. The caller sees only validated invocations,
//! never a provider-authored tool result or a substitute approval.

use super::*;
use rig_core::message::Message;

pub(super) trait ToolWire {
    fn needs_relaxed_schema(&self) -> bool;
    fn capture(&self, response: &CompletionResponse);
    fn configure(
        &self,
        request: CompletionRequest,
        protocol: RigProtocol,
    ) -> Result<CompletionRequest, InferenceError>;
}
impl ToolWire for ToolTurn {
    /// Rig applies strictness to the whole catalogue. A single open dictionary
    /// or optional argument must survive projection, even for a text-only reply.
    fn needs_relaxed_schema(&self) -> bool {
        (!self.preserve_client_history || self.embedded_catalogue)
            && self.definitions.iter().any(|(_, _, schema)| {
                !structured_tools::strict_compatible(schema)
            })
    }

    fn capture(&self, response: &CompletionResponse) {
        if response.unfinished_calls().next().is_none()
            && let Some(mut message) = response.message()
        {
            // Only the native worker owns these declarations. Client tools
            // and the embedded SDK must keep their original wire arguments.
            if self.native_calls && let Message::Assistant(assistant) = &mut message {
                for part in assistant.content.iter_mut() {
                    if let AssistantContent::ToolCall(call) = part
                        && let Some((_, _, schema)) = self.definitions.iter()
                            .find(|(name, _, _)| *name == call.function.name.to_string())
                    {
                        crate::app::mcp::arguments::normalize(schema, &mut call.function.arguments);
                    }
                }
            }
            let _ = self.assistant.set(message);
        }
    }

    fn configure(
        &self,
        mut request: CompletionRequest,
        protocol: RigProtocol,
    ) -> Result<CompletionRequest, InferenceError> {
        request.chat_history.extend(self.history.iter().cloned());
        request.chat_history.extend(self.desktop_frame.iter().cloned());
        // Rig normally defers the Chat response schema until a tool has
        // answered. An external client can end the turn with JSON immediately.
        if self.preserve_client_history
            && !self.definitions.is_empty()
            && (protocol == RigProtocol::OpenAiChat
                || matches!(protocol,RigProtocol::Compatible{dialect,responses:false}
                    if dialect.quirks.supports_response_format && !dialect.quirks.response_format_with_tools))
            && let Some(schema) = request.output_schema.take()
        {
            let schema = schema.to_value();
            let name = schema["title"]
                .as_str()
                .ok_or(InferenceError::InvalidRequest(
                    "The Chat response schema must have a name",
                ))?;
            request = request.additional_params(serde_json::json!({"response_format":{
                "type":"json_schema","json_schema":{"name":name,"strict":true,"schema":schema}
            }}));
        }
        // Rig converts tool history to user text in the absence of declarations.
        // Retain the historical names only, with new calls explicitly disabled.
        if self.preserve_client_history && self.definitions.is_empty() {
            let mut names = std::collections::BTreeSet::new();
            for entry in &self.history {
                let Message::Assistant(assistant) = entry.as_ref() else {
                    continue;
                };
                for call in assistant.tool_calls() {
                    if names.insert(call.function.name.to_string()) {
                        request = request.tool(ToolDefinition::new(
                            call.function.name.clone(),
                            "",
                            serde_json::json!({"type":"object","properties":{}}),
                        ));
                    }
                }
            }
            return Ok(if names.is_empty() {
                request
            } else {
                request.tool_choice(ToolChoice::None)
            });
        }
        for (name, description, schema) in &self.definitions {
            let name = ToolName::new(name.clone())
                .map_err(|_| InferenceError::InvalidRequest("Invalid native tool name"))?;
            let mut parameters = schema.clone();
            if !self.preserve_client_history
                && matches!(
                    protocol,
                    RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses | RigProtocol::Codex { .. }
                )
            {
                project_openai_schema(&mut parameters);
            }
            request = request.tool(ToolDefinition::new(name, description.clone(), parameters));
        }
        // The console probe acquires its own permit and invalidates a mixed turn.
        if !self.preserve_client_history
            && matches!(protocol, RigProtocol::Codex { .. })
            && self.definitions.iter().any(|(name, _, _)| name == "console_status")
        {
            request = request.additional_params(serde_json::json!({"parallel_tool_calls":false}));
        } else if self.preserve_client_history
            && let Some(enabled) = self.client_parallel
            && (matches!(
                protocol,
                RigProtocol::OpenAiChat | RigProtocol::OpenAiResponses | RigProtocol::Codex { .. }
            ) || matches!(protocol, RigProtocol::Compatible { dialect, .. }
                if dialect == &CUSTOM || text_options(protocol).parallel_tools))
        {
            request = request.additional_params(serde_json::json!({"parallel_tool_calls":enabled}));
        }
        Ok(request.tool_choice(if let Some(name) = &self.selected {
            ToolChoice::Specific {
                function_names: vec![ToolName::new(name.clone()).map_err(|_| {
                    InferenceError::InvalidRequest("Invalid client function choice")
                })?],
            }
        } else if self.required {
            ToolChoice::Required
        } else {
            ToolChoice::Auto
        }))
    }
}

/// Both buffered and streaming Responses verify each raw
/// function item before it enters the same worker checks as Chat Completions.
/// Invalid or unexpected items cause the terminal document to be rejected,
/// while its measured usage is still accounted for.
pub(super) fn responses_proposals(
    response: &CompletionResponse,
    evidence: &PhysicalEvidence,
) -> Option<Vec<AIMessage>> {
    let turn = evidence.tools.get()?;
    let scope = evidence.call_id?;
    if !turn.preserve_client_history || turn.definitions.is_empty() {
        return None;
    }
    let mut messages = Vec::new();
    for item in response.raw["output"]
        .as_array()?
        .iter()
        .filter(|v| v["type"] == "function_call")
    {
        if item.get("status").is_some_and(|s| s != "completed") {
            return None;
        }
        let arguments: Value = serde_json::from_str(item["arguments"].as_str()?).ok()?;
        let Value::Object(arguments) = arguments else {
            return None;
        };
        messages.push(snapshot(AIMessage {
            message_type: MessageType::Tool,
            tool_name: Some(item["name"].as_str()?.to_owned()),
            tool_arguments: Some(arguments),
            tool_call_external_id: Some(item["call_id"].as_str()?.to_owned()),
            ..AIMessage::text(String::new(), format!("{scope}:{}", messages.len()))
        }));
    }
    Some(messages)
}
