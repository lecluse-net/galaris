//! Translate one authenticated Claude SDK turn. Only Claude may schedule tools.
//! Every generated frame still goes through the gateway receipt and durable trailer.
use crate::app::inference::rig::{ModelDriver, PhysicalCall};
use super::EmbeddedAuthority;
use crate::app::{
    inference::{
        contracts::{InferenceError, InferenceOrigin, InferenceRequest, MessageType, StreamMode},
        facade::{InferenceFacade, PhysicalAgentEvent},
    },
    inference::{chat_proxy::{self, anthropic, client_tools}, model_admission::AdmittedModel, rig::ToolTurn},
};
use futures_util::{StreamExt, stream::BoxStream};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PREFIX: &str = "mcp__galaris__";
const INVALID: InferenceError = InferenceError::Protocol("Invalid translated provider response");

fn local_name(item: &mut Value) -> Result<(), InferenceError> {
    let name = item["name"].as_str().and_then(|s| s.strip_prefix(PREFIX))
        .ok_or(InferenceError::Forbidden)?;
    item["name"] = json!(name);
    Ok(())
}

pub(super) fn translate(mut body: Map<String, Value>) -> Result<(Value, anthropic::Protocol), InferenceError> {
    // Restore the prefix only after validating the exact offered function name.
    for tool in body.get_mut("tools").and_then(Value::as_array_mut).into_iter().flatten() {
        local_name(tool)?;
    }
    for message in body.get_mut("messages").and_then(Value::as_array_mut).into_iter().flatten() {
        for block in message["content"].as_array_mut().into_iter().flatten() {
            if block["type"] == "tool_use" {
                local_name(block)?;
            }
        }
    }
    anthropic::translate(body)
        .map_err(|_| InferenceError::InvalidRequest("Unsupported Claude Agent content"))
}

pub(super) struct Turn {
    request: InferenceRequest,
    tools: Option<ToolTurn>,
}

pub(super) fn prepare(
    body: &Map<String, Value>,
    model: &AdmittedModel,
    authority: &EmbeddedAuthority,
) -> Result<Turn, InferenceError> {
    let (mut raw, _) = translate(body.clone())?;
    let mut tools = client_tools::parse(&raw)?;
    // The SDK owns the transcript, but Galaris owns these declarations.
    // Let Rig preserve optional arguments and open dictionaries on the wire.
    if let Some(turn) = &mut tools {
        turn.embedded_catalogue = true;
    }
    // ToolTurn owns this wire option. Forwarding it again as a sampling
    // parameter would cause Responses providers to reject the request.
    raw.as_object_mut().ok_or(INVALID)?.remove("parallel_tool_calls");
    let request = chat_proxy::work_request(raw, authority, &model.driver)?;
    Ok(Turn { request, tools })
}

fn frame(kind: &str, mut payload: Value) -> Vec<u8> {
    payload["type"] = json!(kind);
    format!("event: {kind}\ndata: {payload}\n\n").into_bytes()
}

pub(super) async fn stream(
    turn: Turn, model: &AdmittedModel, id: Uuid, cancellation: CancellationToken,
    diagnostics: &mut Map<String, Value>,
    store: &super::super::store::InferenceStore,
) -> Result<BoxStream<'static, Result<Vec<u8>, InferenceError>>, super::super::store::ProfileFallbackReason> {
    let mut transport = model.driver.physical_call_for(id);
    if let Some(tools) = &turn.tools {
        transport = transport.with_tools(tools.clone());
    }
    let show_thinking = matches!(turn.request.origin, InferenceOrigin::Deep { .. });
    let llm_id = turn.request.llm_id;
    let mut events = InferenceFacade::physical_tool_stream(&transport, turn.request, cancellation);
    store.warn_context(id, llm_id, transport.context_warning()).await;
    // A provider rejection is eligible only before any output reaches Claude.
    let first = events.next().await;
    if let Some(PhysicalAgentEvent::Result { result, .. }) = &first
        && !result.success
    {
        // A non-retryable rejection (including HTTP 400) also needs a receipt.
        transport.record_rejection(diagnostics);
        if result.usage.output_tokens == 0
            && let Some(reason) = transport.eligible_profile_failure()
        {
            return Err(reason);
        }
    }
    let mut events = futures_util::stream::iter(first).chain(events);
    let model_name = model.model_name.clone();
    Ok(Box::pin(async_stream::try_stream! {
        yield frame("message_start", json!({"message":{"type":"message","id":format!("msg_{}",id.simple()),
            "role":"assistant","model":model_name,"content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":0,"output_tokens":0}}}));
        let mut emitted = String::new();
        let mut index = 0usize;
        let mut thinking = String::new();
        let mut snapshots = std::collections::HashMap::<Option<String>,String>::new();
        let result = loop {
            match events.next().await.ok_or(INVALID)? {
                PhysicalAgentEvent::Message { message } => {
                    // Some drivers send summary deltas followed by a cumulative
                    // snapshot. Others only send the completed block.
                    if show_thinking && emitted.is_empty() && message.success
                        && message.message_type == MessageType::Tool
                        && message.tool_name.as_deref() == Some("thinking")
                        && message.tool_arguments.is_none() && message.tool_result.is_none()
                        && message.tool_call_external_id.is_none() && !message.content.is_empty()
                    {
                        if thinking.is_empty() {
                            yield frame("content_block_start",json!({"index":index,"content_block":{"type":"thinking","thinking":""}}));
                        }
                        let delta = if message.stream_mode == StreamMode::Snapshot {
                            message.content.strip_prefix(&thinking).unwrap_or_default()
                        } else { &message.content };
                        if !delta.is_empty() {
                            yield frame("content_block_delta",json!({"index":index,"delta":{"type":"thinking_delta","thinking":delta}}));
                            thinking.push_str(delta);
                        }
                        if message.stream_complete == Some(true) {
                            yield frame("content_block_stop",json!({"index":index}));
                            index += 1;
                            thinking.clear();
                        }
                        continue;
                    }
                    if message.message_type != MessageType::Text || message.tool_name.is_some() {
                        continue;
                    }
                    if !thinking.is_empty() {
                        yield frame("content_block_stop",json!({"index":index}));
                        index += 1;
                        thinking.clear();
                    }
                    let prior = snapshots.entry(message.stream_id).or_default();
                    let delta = if message.stream_mode == StreamMode::Snapshot {
                        message.content.strip_prefix(prior.as_str()).ok_or(INVALID)?
                    } else { &message.content };
                    if delta.is_empty() { continue; }
                    if emitted.is_empty() {
                        yield frame("content_block_start",json!({"index":index,"content_block":{"type":"text","text":""}}));
                    }
                    prior.push_str(delta);
                    emitted.push_str(delta);
                    yield frame("content_block_delta", json!({"index":index,"delta":{"type":"text_delta","text":delta}}));
                }
                PhysicalAgentEvent::Result { result, .. } => break result,
            }
        };
        if !result.success {
            Err(InferenceError::Provider("The Work model did not complete its response."))?;
        }
        if !thinking.is_empty() {
            yield frame("content_block_stop",json!({"index":index}));
            index += 1;
        }
        if let Some(tools) = &turn.tools {
            client_tools::validate(tools, &result)?;
        }
        let proposal = result.metadata.get("finish_reason").and_then(Value::as_str) == Some("tool_calls");
        if !proposal {
            let tail = result.result.strip_prefix(&emitted).ok_or(INVALID)?;
            if !tail.is_empty() {
                if emitted.is_empty() {
                    yield frame("content_block_start",json!({"index":index,"content_block":{"type":"text","text":""}}));
                }
                emitted.push_str(tail);
                yield frame("content_block_delta", json!({"index":index,"delta":{"type":"text_delta","text":tail}}));
            }
        }
        if !emitted.is_empty() { yield frame("content_block_stop",json!({"index":index})); }
        if proposal {
            let message = result.messages.iter().find(|m| m.tool_arguments.is_some()).ok_or(INVALID)?;
            let index = index + usize::from(!emitted.is_empty());
            let name = message.tool_name.as_ref().ok_or(INVALID)?;
            let call_id = message.tool_call_external_id.as_ref().ok_or(INVALID)?;
            yield frame("content_block_start",json!({"index":index,"content_block":{
                "type":"tool_use","id":call_id,"name":format!("{PREFIX}{name}"),"input":{}}}));
            yield frame("content_block_delta",json!({"index":index,"delta":{
                "type":"input_json_delta","partial_json":json!(message.tool_arguments).to_string()}}));
            yield frame("content_block_stop",json!({"index":index}));
        }
        let usage = result.usage;
        let reason = if proposal { "tool_use" } else { "end_turn" };
        yield frame("message_delta", json!({"delta":{"stop_reason":reason,"stop_sequence":null},"usage":{
            "input_tokens":usage.input_tokens.saturating_sub(usage.cache_read_tokens).saturating_sub(usage.cache_write_tokens),
            "cache_read_input_tokens":usage.cache_read_tokens,"cache_creation_input_tokens":usage.cache_write_tokens,
            "output_tokens":usage.output_tokens,"output_tokens_details":{"thinking_tokens":usage.reasoning_tokens}}}));
        yield frame("message_stop",json!({}));
    }))
}
