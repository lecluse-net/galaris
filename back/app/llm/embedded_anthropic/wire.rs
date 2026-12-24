use std::collections::{BTreeMap, BTreeSet};

use rig_core::http_client::framing::{SseEvent, SseFramer};
use serde_json::{Map, Value, json};
use crate::app::mcp::native::console::work::{WorkTool, Grant as WorkGrant};

mod console;
pub(super) use console::console_history;

use crate::app::{
    harness::claude::{
        ToolExchange, ToolHistoryEntry, tool_history_commitment, tool_history_commitment_for,
    },
    harness::contracts::{
        AIMessage, AIResult, InferenceError, InferenceRequest, MessageType, ModelParameters,
        Output, StreamMode, UsageQuality,
    },
    services::team_directory::{DirectoryRead, DirectoryReads, TEAM_NOT_FOUND_MESSAGE},
};

use super::{
    EmbeddedAuthority,
    image::{self, ImageStamp},
};

const MAX_REPLY_BYTES: usize = 32 * 1024 * 1024;
const MAX_PENDING_FRAME: usize = 2 * 1024 * 1024;
const MAX_BLOCKS: usize = 1024;
const MAX_TOOL_INPUT_BYTES: usize = 8 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Tools {
    Work { grant: WorkGrant, advertised: bool, names: std::sync::Arc<BTreeSet<String>> },
    None,
    History,
    EnabledDirectory {
        advertised: DirectoryReads,
        required: DirectoryReads,
    },
    Proposal,
    ScopedProposal {
        read: DirectoryRead,
        advertised: DirectoryReads,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectoryAccess {
    Work(WorkGrant),
    None,
    Read(DirectoryReads),
    Propose,
    ResumeAgents([u8; 32]),
    ProposeScoped(DirectoryRead, DirectoryReads),
    Resume([u8; 32]),
    ResumeMembers([u8; 32]),
}

impl Tools {
    pub(super) fn requires_binding(&self) -> bool {
        *self != Self::None
    }
}

#[cfg(test)]
pub(super) fn provider_body(
    body: Map<String, Value>,
    model: &str,
    reasoning_effort: Option<&str>,
    directory: DirectoryAccess,
) -> Result<(Map<String, Value>, Tools), InferenceError> {
    provider_body_for_grant(body, model, reasoning_effort, directory, None)
}

pub(super) fn provider_body_for_grant(
    body: Map<String, Value>,
    model: &str,
    reasoning_effort: Option<&str>,
    directory: DirectoryAccess,
    image: Option<&ImageStamp>,
) -> Result<(Map<String, Value>, Tools), InferenceError> {
    if body.get("stream") != Some(&Value::Bool(true))
        || !body
            .get("max_tokens")
            .and_then(Value::as_u64)
            .is_some_and(|tokens| tokens != 0 && u32::try_from(tokens).is_ok())
    {
        return Err(InferenceError::InvalidRequest(
            "Claude requires a streamed Messages request with a token limit.",
        ));
    }
    bound_body(body, model, reasoning_effort, false, directory, image)
}

#[cfg(test)]
pub(super) fn count_body(
    body: Map<String, Value>,
    model: &str,
    reasoning_effort: Option<&str>,
    directory: DirectoryAccess,
) -> Result<(Map<String, Value>, Tools), InferenceError> {
    count_body_for_grant(body, model, reasoning_effort, directory, None)
}

pub(super) fn count_body_for_grant(
    mut body: Map<String, Value>,
    model: &str,
    reasoning_effort: Option<&str>,
    directory: DirectoryAccess,
    image: Option<&ImageStamp>,
) -> Result<(Map<String, Value>, Tools), InferenceError> {
    // Older SDKs can send the same request shape to the count route. Neither
    // sampling parameters nor the generation token limit belong upstream here.
    for field in [
        "stream",
        "max_tokens",
        "temperature",
        "top_p",
        "top_k",
        "stop_sequences",
        "metadata",
    ] {
        body.remove(field);
    }
    bound_body(body, model, reasoning_effort, true, directory, image)
}

fn bound_body(
    mut body: Map<String, Value>,
    model: &str,
    reasoning_effort: Option<&str>,
    count_only: bool,
    directory: DirectoryAccess,
    image: Option<&ImageStamp>,
) -> Result<(Map<String, Value>, Tools), InferenceError> {
    if !body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|values| !values.is_empty())
    {
        return Err(InferenceError::InvalidRequest(
            "Claude Messages requires a conversation.",
        ));
    }
    if image.is_some() && directory != DirectoryAccess::None {
        return Err(InferenceError::Forbidden);
    }
    image::verify_body(&mut body, image)?;
    // Opus 5.5 puts CLI host information and its wire identity in a
    // per-turn system message. Preserve the authoritative system prompt
    // and every user, assistant and tool block on both gateway routes.
    if body.get("model").and_then(Value::as_str) == Some("claude-opus-5-5") {
        let messages = body.get_mut("messages").and_then(Value::as_array_mut)
            .ok_or(InferenceError::Forbidden)?;
        messages.retain(|message| {
            if message["role"] != "system" { return true; }
            let text = match &message["content"] {
                Value::String(text) => Some(text.as_str()),
                Value::Array(blocks) if blocks.len() == 1 && blocks[0]["type"] == "text" =>
                    blocks[0]["text"].as_str(),
                _ => None,
            };
            !text.is_some_and(|s| s.starts_with("# Environment\nYou have been invoked in the following environment:"))
        });
        if messages.is_empty() { return Err(InferenceError::Forbidden); }
    }

    let tools = tool_policy(&mut body, directory)?;
    if !count_only
        && (matches!(tools, Tools::Proposal | Tools::Work { advertised: true, .. })
            || matches!(tools, Tools::ScopedProposal { advertised, .. } if advertised != DirectoryReads::NONE))
    {
        body.insert(
            "tool_choice".into(),
            json!({"type":"auto","disable_parallel_tool_use":true}),
        );
    }
    let allowed = |key: &str| {
        matches!(
            key,
            "model"
                | "messages"
                | "system"
                | "tools"
                | "tool_choice"
                | "cache_control"
                | "context_management"
                | "thinking"
                | "output_config"
        ) || (!count_only
            && matches!(
                key,
                "stream"
                    | "max_tokens"
                    | "temperature"
                    | "top_p"
                    | "top_k"
                    | "stop_sequences"
                    | "metadata"
            ))
    };
    let invalid_context = body.get("context_management").is_some_and(|context| {
        !context.as_object().is_some_and(|fields| {
            fields.len() == 1
                && context["edits"].as_array().is_some_and(|edits| {
                    edits.iter().all(|edit| {
                        matches!(
                            edit["type"].as_str(),
                            Some("clear_thinking_20251015" | "clear_tool_uses_20250919")
                        )
                    })
                })
        })
    });
    if invalid_context || body.keys().any(|key| !allowed(key)) {
        return Err(InferenceError::InvalidRequest(
            "This Claude gateway only accepts its admitted model conversation.",
        ));
    }

    body.insert("model".into(), Value::String(model.to_owned()));
    if let Some(effort) = reasoning_effort {
        let output = body.entry("output_config").or_insert_with(|| json!({}));
        let output = output
            .as_object_mut()
            .ok_or(InferenceError::InvalidRequest(
                "Invalid Claude output configuration.",
            ))?;
        if effort == "none" {
            output.remove("effort");
            if output.is_empty() {
                body.remove("output_config");
            }
            body.insert("thinking".into(), json!({"type": "disabled"}));
            body.remove("context_management");
        } else {
            output.insert("effort".into(), Value::String(effort.to_owned()));
        }
    }
    Ok((body, tools))
}

fn tool_policy(
    body: &mut Map<String, Value>,
    directory: DirectoryAccess,
) -> Result<Tools, InferenceError> {
    match directory {
        DirectoryAccess::Work(grant) => return console::policy(body, grant),
        DirectoryAccess::Resume(commitment) => {
            return resume_history(body, commitment, DirectoryRead::List);
        }
        DirectoryAccess::ResumeAgents(commitment) => {
            return resume_history(body, commitment, DirectoryRead::Agents);
        }
        DirectoryAccess::ResumeMembers(commitment) => {
            return resume_history(body, commitment, DirectoryRead::Members);
        }
        _ => {}
    }
    let denied = InferenceError::InvalidRequest("This Claude gateway rejected an unadmitted tool.");
    let allowed = match directory {
        DirectoryAccess::Read(reads) | DirectoryAccess::ProposeScoped(_, reads) => reads,
        DirectoryAccess::Propose => DirectoryReads::LIST,
        _ => DirectoryReads::NONE,
    };
    let mut advertised = DirectoryReads::NONE;
    if let Some(tools) = body.get_mut("tools") {
        let entries = tools.as_array_mut().ok_or(denied)?;
        for entry in entries {
            let tool = entry.as_object_mut().ok_or(denied)?;
            let read = tool
                .get("name")
                .and_then(Value::as_str)
                .and_then(DirectoryRead::from_wire_name)
                .ok_or(denied)?;
            if !allowed.contains(read)
                || !advertised.insert(read)
                || tool.get("type").is_some_and(|value| value != "custom")
                || tool
                    .get("input_schema")
                    .is_none_or(|schema| !schema.is_object())
                || tool.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "type" | "name" | "description" | "input_schema" | "cache_control"
                    )
                })
            {
                return Err(denied);
            }
            tool.insert("description".into(), json!(read.description()));
            tool.insert("input_schema".into(), read.schema());
        }
    }
    if let Some(choice) = body.get("tool_choice")
        && !choice.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "disable_parallel_tool_use"))
                && (choice["type"] == "none"
                    || advertised != DirectoryReads::NONE && choice["type"] == "auto")
                && fields
                    .get("disable_parallel_tool_use")
                    .is_none_or(Value::is_boolean)
        })
    {
        return Err(denied);
    }
    let mut seen_calls = BTreeSet::new();
    let mut previous_calls = BTreeMap::new();
    let mut required = advertised;
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(denied)?;
    for entry in messages {
        let assistant = entry["role"] == "assistant";
        let user = entry["role"] == "user";
        for block in entry
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            match block["type"].as_str() {
                Some("tool_use")
                    if (matches!(directory, DirectoryAccess::Read(_))
                        || matches!(directory, DirectoryAccess::ProposeScoped(..))
                            && block["name"] == DirectoryRead::List.wire_name())
                        && assistant
                        && is_local_directory_call(block) =>
                {
                    let read = block["name"]
                        .as_str()
                        .and_then(DirectoryRead::from_wire_name)
                        .ok_or(denied)?;
                    let id = tool_id(&block["id"]).ok_or(denied)?;
                    if !allowed.contains(read)
                        || !read.valid_arguments(&block["input"])
                        || !seen_calls.insert(id.to_owned())
                    {
                        return Err(denied);
                    }
                    previous_calls.insert(id.to_owned(), read);
                    required.insert(read);
                }
                Some("tool_result")
                    if matches!(
                        directory,
                        DirectoryAccess::Read(_) | DirectoryAccess::ProposeScoped(..)
                    ) && user
                        && (block["content"].is_string()
                            || block["content"].as_array().is_some_and(|content| {
                                content
                                    .iter()
                                    .all(|part| part["type"] == "text" && part["text"].is_string())
                            })) =>
                {
                    let id = tool_id(&block["tool_use_id"]).ok_or(denied)?;
                    let read = previous_calls.remove(id).ok_or(denied)?;
                    if read == DirectoryRead::Members {
                        normalize_member_result(block)?;
                    } else {
                        retain_first_result_text(block);
                    }
                }
                Some(kind) if kind.ends_with("tool_use") || kind.ends_with("tool_result") => {
                    return Err(denied);
                }
                _ => {}
            }
        }
    }
    if !previous_calls.is_empty() {
        return Err(denied);
    }
    if body
        .get("tool_choice")
        .is_some_and(|choice| choice["type"] == "none")
    {
        advertised = DirectoryReads::NONE;
    }
    Ok(match directory {
        DirectoryAccess::Propose if advertised != DirectoryReads::NONE => Tools::Proposal,
        DirectoryAccess::ProposeScoped(read, _) if required != DirectoryReads::NONE => {
            Tools::ScopedProposal { advertised, read }
        }
        DirectoryAccess::Propose if required != DirectoryReads::NONE => {
            return Err(denied);
        }
        DirectoryAccess::Read(_) if required != DirectoryReads::NONE => Tools::EnabledDirectory {
            advertised,
            required,
        },
        _ => Tools::None,
    })
}

fn normalize_member_result(block: &mut Value) -> Result<(), InferenceError> {
    if block["content"].is_array() {
        retain_first_result_text(block);
    } else if block["is_error"] == true && block["content"] != TEAM_NOT_FOUND_MESSAGE {
        // Claude Code 2.1.328 coalesces MCP errors and its token count into
        // one string. Remove only this verified annotation for the bounded Members error.
        let token_count = block["content"]
            .as_str()
            .and_then(|text| text.strip_prefix(TEAM_NOT_FOUND_MESSAGE))
            .and_then(|note| note.strip_prefix("\n\n<system-reminder>\n<total_tokens>"))
            .and_then(|note| note.strip_suffix(" tokens left</total_tokens>\n</system-reminder>"))
            .filter(|count| {
                !count.is_empty()
                    && count.len() <= 20
                    && count.bytes().all(|byte| byte.is_ascii_digit())
            });
        if token_count.is_none() {
            return Err(InferenceError::Forbidden);
        }
        block["content"] = json!(TEAM_NOT_FOUND_MESSAGE);
    }
    Ok(())
}

fn retain_first_result_text(block: &mut Value) {
    if let Some(parts) = block.get_mut("content").and_then(Value::as_array_mut) {
        // The pinned CLI separates the MCP text from its annotation with one
        // newline. The gateway still checks the exact first text against the receipt.
        if parts.len() > 1
            && let Some(receipt) = parts[0]["text"]
                .as_str()
                .and_then(|text| text.strip_suffix('\n'))
        {
            parts[0]["text"] = json!(receipt);
        }
        parts.truncate(1);
    }
}

#[cfg(test)]
pub(super) fn member_history(
    body: &Map<String, Value>,
) -> Result<Vec<(ToolExchange, bool)>, InferenceError> {
    directory_history(body, DirectoryRead::Members)
}

pub(super) fn list_history(body: &Map<String, Value>) -> Result<Vec<ToolExchange>, InferenceError> {
    directory_history(body, DirectoryRead::List)?
        .into_iter()
        .map(|(pair, is_error)| {
            if is_error {
                Err(InferenceError::Forbidden)
            } else {
                Ok(pair)
            }
        })
        .collect()
}

pub(super) fn directory_history(
    body: &Map<String, Value>,
    read: DirectoryRead,
) -> Result<Vec<(ToolExchange, bool)>, InferenceError> {
    let mut pending = BTreeMap::new();
    let mut receipts = Vec::new();
    for entry in body["messages"].as_array().into_iter().flatten() {
        for block in entry["content"].as_array().into_iter().flatten() {
            if block["type"] == "tool_use" && block["name"] == read.wire_name() {
                let id = tool_id(&block["id"]).ok_or(InferenceError::Forbidden)?;
                let arguments = block["input"]
                    .as_object()
                    .ok_or(InferenceError::Forbidden)?;
                if pending.insert(id, arguments).is_some() {
                    return Err(InferenceError::Forbidden);
                }
            }
            if block["type"] == "tool_result"
                && let Some(id) = tool_id(&block["tool_use_id"])
                && let Some(arguments) = pending.remove(id)
            {
                let is_error = match block.get("is_error") {
                    Some(value) => value.as_bool().ok_or(InferenceError::Forbidden)?,
                    None => false,
                };
                let text = match &block["content"] {
                    Value::String(text) => Some(text.as_str()),
                    Value::Array(parts) => match parts.as_slice() {
                        [part] if part["type"] == "text" => part["text"].as_str(),
                        _ => None,
                    },
                    _ => None,
                }
                .filter(|text| text.chars().count() <= 4_000)
                .ok_or(InferenceError::Forbidden)?;
                receipts.push((
                    ToolExchange {
                        id: id.into(),
                        arguments: arguments.clone(),
                        content: text.into(),
                    },
                    is_error,
                ));
            }
        }
    }
    if !pending.is_empty() {
        return Err(InferenceError::Forbidden);
    }
    Ok(receipts)
}

fn resume_history(
    body: &mut Map<String, Value>,
    expected: [u8; 32],
    resolved: DirectoryRead,
) -> Result<Tools, InferenceError> {
    let denied = InferenceError::Forbidden;
    if body
        .get("tools")
        .is_some_and(|tools| tools.as_array().is_none_or(|a| !a.is_empty()))
        || body
            .get("tool_choice")
            .is_some_and(|choice| *choice != json!({"type":"none"}))
    {
        return Err(denied);
    }

    let mut history = Vec::new();
    let mut open = None;
    let mut non_list_seen = false;
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(denied)?;
    for entry in messages {
        let assistant = entry["role"] == "assistant";
        let user = entry["role"] == "user";
        for block in entry
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            match block["type"].as_str() {
                Some("tool_use") if assistant && is_local_directory_call(block) => {
                    let read = block["name"]
                        .as_str()
                        .and_then(DirectoryRead::from_wire_name)
                        .ok_or(denied)?;
                    if open.is_some()
                        || non_list_seen
                        || (read != DirectoryRead::List && resolved != read)
                        || !read.valid_arguments(&block["input"])
                        || block.as_object().is_none_or(|fields| {
                            fields.keys().any(|key| {
                                !matches!(
                                    key.as_str(),
                                    "type"
                                        | "id"
                                        | "name"
                                        | "input"
                                        | "caller"
                                        | "toolset_name"
                                        | "cache_control"
                                )
                            })
                        })
                    {
                        return Err(denied);
                    }
                    let id = tool_id(&block["id"]).ok_or(denied)?;
                    let args = block["input"].as_object().ok_or(denied)?;
                    open = Some((id.to_owned(), args.clone(), read));
                    non_list_seen = read != DirectoryRead::List;
                }
                Some("tool_result") if user => {
                    let (id, arguments, read) = open.take().ok_or(denied)?;
                    if block["tool_use_id"] != id
                        || block.as_object().is_none_or(|fields| {
                            fields.keys().any(|key| {
                                !matches!(
                                    key.as_str(),
                                    "type"
                                        | "tool_use_id"
                                        | "content"
                                        | "is_error"
                                        | "cache_control"
                                )
                            })
                        })
                    {
                        return Err(denied);
                    }
                    if resolved != DirectoryRead::List && read == DirectoryRead::List {
                        if let Some(parts) = block["content"].as_array()
                            && !parts
                                .iter()
                                .all(|part| part["type"] == "text" && part["text"].is_string())
                        {
                            return Err(denied);
                        }
                        retain_first_result_text(block);
                    }
                    let content = match &block["content"] {
                        Value::String(text) => text.as_str(),
                        Value::Array(parts) => {
                            let [part] = parts.as_slice() else {
                                return Err(denied);
                            };
                            if part["type"] != "text"
                                || part.as_object().is_none_or(|fields| {
                                    fields.keys().any(|key| {
                                        !matches!(key.as_str(), "type" | "text" | "cache_control")
                                    })
                                })
                            {
                                return Err(denied);
                            }
                            part["text"].as_str().ok_or(denied)?
                        }
                        _ => return Err(denied),
                    };
                    let is_error = match block.get("is_error") {
                        None => false,
                        Some(value) => value.as_bool().ok_or(denied)?,
                    };
                    history.push(ToolHistoryEntry {
                        id,
                        arguments,
                        content: content.into(),
                        is_error,
                    });
                }
                Some(kind) if kind.ends_with("tool_use") || kind.ends_with("tool_result") => {
                    return Err(denied);
                }
                _ => {}
            }
        }
    }
    let commitment = match resolved {
        DirectoryRead::List => tool_history_commitment(&history)?,
        DirectoryRead::Members => tool_history_commitment_for(&history, resolved)?,
        DirectoryRead::Agents => tool_history_commitment_for(&history, resolved)?,
    };
    if open.is_some()
        || history.is_empty()
        || non_list_seen != (resolved != DirectoryRead::List)
        || commitment != expected
    {
        return Err(denied);
    }
    Ok(Tools::History)
}

fn tool_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 200
            && id
                .bytes()
                .all(|byte| matches!(byte, b'-' | b'_') || byte.is_ascii_alphanumeric())
    })
}

fn is_local_directory_call(block: &Value) -> bool {
    block["name"].as_str().and_then(DirectoryRead::from_wire_name).is_some() && direct_call(block)
}

fn direct_call(block: &Value) -> bool {
    block.as_object().is_some_and(|fields| {
        fields.get("toolset_name").is_none_or(Value::is_null)
            && fields.get("caller").is_none_or(|caller| {
                caller.is_null()
                    || caller
                        .as_object()
                        .is_some_and(|value| value.len() == 1 && caller["type"] == "direct")
            })
    })
}

fn visible_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(super) fn journal_request(
    body: &Map<String, Value>,
    authority: &EmbeddedAuthority,
) -> (Value, AIResult) {
    // Keep opaque provider input on the wire. Trace history uses the common
    // textual projection and does not store a replayable provider signature.
    let messages: Vec<Value> = body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let role = entry["role"].as_str()?;
            if !matches!(role, "user" | "assistant") {
                return None;
            }
            Some(json!({"role": role, "content": visible_text(&entry["content"])}))
        })
        .collect();
    let prompt = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
        .to_owned();
    let system_prompt = body.get("system").map(visible_text).unwrap_or_default();
    let request = InferenceRequest {
        run_id: authority.run_id,
        llm_id: authority.model_id,
        origin: authority.origin,
        prompt,
        system_prompt,
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: authority.purpose.into(),
        deadline_seconds: None,
    };
    let journal = json!({
        "prompt": request.prompt,
        "system_prompt": request.system_prompt,
        "history": messages,
        "llm_id": request.llm_id,
        "agent_run_id": request.run_id,
        "origin": request.origin,
        "reasoning_effort": authority.reasoning_effort,
        "correlation_ref": authority.correlation_ref,
        "protocol": "anthropic",
        "purpose": request.purpose,
    });
    (journal, AIResult::new(&request))
}

pub(super) struct Receipt {
    framer: SseFramer,
    bytes: usize,
    started: bool,
    terminal: bool,
    tools: Tools,
    input_reported: bool,
    final_output_reported: bool,
    seen_blocks: BTreeSet<u64>,
    open_blocks: BTreeMap<u64, Option<AIMessage>>,
    open_tools: BTreeMap<u64, ToolBlock>,
    tool_ids: BTreeSet<String>,
    pub result: AIResult,
    pub finish_reason: Option<String>,
}

#[derive(Clone)]
enum AdmittedTool {
    Directory(DirectoryRead),
    Work(WorkTool),
}

impl AdmittedTool {
    fn name(&self) -> &str {
        match self {
            Self::Directory(read) => read.name(),
            Self::Work(tool) => tool.name(),
        }
    }

    fn valid_arguments(&self, args: &Value) -> bool {
        match self {
            Self::Directory(read) => read.valid_arguments(args),
            Self::Work(tool) => tool.valid_arguments(args),
        }
    }

    fn input_limit(&self) -> usize {
        match self {
            Self::Directory(_) => MAX_TOOL_INPUT_BYTES,
            Self::Work(_) => 256 * 1024, // Includes JSON escapes for command and cwd.
        }
    }
}

struct ToolBlock {
    tool: AdmittedTool,
    id: String,
    initial_input: Value,
    streamed_input: String,
}

impl Receipt {
    pub(super) fn new(result: AIResult, tools: Tools) -> Self {
        Self {
            framer: SseFramer::new(),
            bytes: 0,
            started: false,
            terminal: false,
            tools,
            input_reported: false,
            final_output_reported: false,
            seen_blocks: BTreeSet::new(),
            open_blocks: BTreeMap::new(),
            open_tools: BTreeMap::new(),
            tool_ids: BTreeSet::new(),
            result,
            finish_reason: None,
        }
    }

    pub(super) fn frames(&mut self, data: &[u8]) -> Result<Vec<SseEvent>, InferenceError> {
        self.bytes = self.bytes.saturating_add(data.len());
        if self.bytes > MAX_REPLY_BYTES {
            return Err(InferenceError::Protocol(
                "Claude upstream response exceeds its byte limit.",
            ));
        }
        let frames: Vec<_> = self.framer.push(data).collect();
        if self.framer.pending() > MAX_PENDING_FRAME
            || frames
                .iter()
                .any(|frame| frame.data.len() > MAX_PENDING_FRAME)
        {
            return Err(InferenceError::Protocol(
                "Claude upstream event exceeds its byte limit.",
            ));
        }
        Ok(frames)
    }

    pub(super) fn observe(
        &mut self,
        frame: &SseEvent,
    ) -> Result<Option<AIMessage>, InferenceError> {
        let invalid = InferenceError::Protocol("The Claude upstream returned an invalid event.");
        let payload: Value = serde_json::from_str(&frame.data).map_err(|_| invalid)?;
        let kind = payload["type"].as_str().ok_or(invalid)?;
        if (frame.event != "message" && frame.event != kind) || self.terminal {
            return Err(invalid);
        }
        match kind {
            "ping" => {}
            "error" => {
                return Err(InferenceError::Provider(
                    "The Claude upstream failed during generation.",
                ));
            }
            "message_start" => {
                if self.started
                    || !payload["message"].as_object().is_some_and(|message| {
                        message
                            .get("content")
                            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty))
                    })
                {
                    return Err(invalid);
                }
                self.started = true;
                self.result.usage.requests = 1;
                self.observe_usage(&payload["message"]["usage"], false);
            }
            _ if !self.started => return Err(invalid),
            "content_block_start" => {
                let index = payload["index"].as_u64().ok_or(invalid)?;
                if self.seen_blocks.len() >= MAX_BLOCKS || !self.seen_blocks.insert(index) {
                    return Err(invalid);
                }
                let block = &payload["content_block"];
                let id = format!("anthropic:{index}");
                let message = match block["type"].as_str().ok_or(invalid)? {
                    "text" => Some(AIMessage::text(
                        block["text"].as_str().ok_or(invalid)?.into(),
                        id,
                    )),
                    "thinking" => Some(AIMessage::thinking(
                        block["thinking"].as_str().ok_or(invalid)?.into(),
                        id,
                    )),
                    "tool_use" if direct_call(block) => {
                        let name = block["name"].as_str().ok_or(invalid)?;
                        let tool = if let Tools::Work { ref names, advertised: true, .. } = self.tools {
                            let tool = WorkTool::from_wire_name(name).ok_or(invalid)?;
                            if !names.contains(tool.name()) || !self.tool_ids.is_empty() {
                                return Err(invalid);
                            }
                            AdmittedTool::Work(tool)
                        } else {
                            let read = DirectoryRead::from_wire_name(name).ok_or(invalid)?;
                            let allowed = match self.tools {
                                Tools::EnabledDirectory { advertised, .. } => advertised.contains(read),
                                Tools::Proposal => read == DirectoryRead::List && self.tool_ids.is_empty(),
                                Tools::ScopedProposal { advertised, .. } => advertised.contains(read) && self.tool_ids.is_empty(),
                                _ => false,
                            };
                            if !allowed { return Err(invalid); }
                            AdmittedTool::Directory(read)
                        };
                        let input = block["input"].as_object().ok_or(invalid)?;
                        let tool_id = tool_id(&block["id"]).ok_or(invalid)?.to_owned();
                        if !self.tool_ids.insert(tool_id.clone())
                            || !input.is_empty() && !tool.valid_arguments(&block["input"])
                        {
                            return Err(invalid);
                        }
                        self.open_tools.insert(
                            index,
                            ToolBlock {
                                tool,
                                id: tool_id,
                                initial_input: block["input"].clone(),
                                streamed_input: String::new(),
                            },
                        );
                        return Ok(None);
                    }
                    kind if kind.ends_with("tool_use") || kind.ends_with("tool_result") => {
                        return Err(InferenceError::Protocol(
                            "The Claude upstream returned an unadmitted tool.",
                        ));
                    }
                    _ => None,
                };
                self.open_blocks.insert(index, message);
            }
            "content_block_delta" => {
                let index = payload["index"].as_u64().ok_or(invalid)?;
                if let Some(tool) = self.open_tools.get_mut(&index) {
                    let delta = &payload["delta"];
                    let fragment = delta["partial_json"].as_str().ok_or(invalid)?;
                    if delta["type"] != "input_json_delta"
                        || tool
                            .initial_input
                            .as_object()
                            .is_none_or(|input| !input.is_empty())
                        || tool.streamed_input.len().saturating_add(fragment.len())
                            > tool.tool.input_limit()
                    {
                        return Err(invalid);
                    }
                    tool.streamed_input.push_str(fragment);
                    return Ok(None);
                }
                let stored = self.open_blocks.get_mut(&index).ok_or(invalid)?;
                if let Some(message) = stored {
                    let delta = &payload["delta"];
                    let text = match delta["type"].as_str() {
                        Some("text_delta") if message.tool_name.is_none() => delta["text"].as_str(),
                        Some("thinking_delta") if message.tool_name.is_some() => {
                            delta["thinking"].as_str()
                        }
                        _ => None,
                    };
                    if let Some(text) = text {
                        message.content.push_str(text);
                    }
                }
            }
            "content_block_stop" => {
                let index = payload["index"].as_u64().ok_or(invalid)?;
                if let Some(tool) = self.open_tools.remove(&index) {
                    let input = if tool.streamed_input.is_empty() {
                        tool.initial_input
                    } else {
                        serde_json::from_str(&tool.streamed_input).map_err(|_| invalid)?
                    };
                    if !tool.tool.valid_arguments(&input) {
                        return Err(invalid);
                    }
                    let message = AIMessage {
                        message_type: MessageType::Tool,
                        tool_name: Some(tool.tool.name().into()),
                        tool_arguments: match input {
                            Value::Object(input) => Some(input),
                            _ => None,
                        },
                        tool_call_external_id: Some(tool.id),
                        stream_mode: StreamMode::Snapshot,
                        stream_complete: Some(true),
                        ..AIMessage::text(String::new(), format!("anthropic:{index}"))
                    };
                    self.result.usage.tool_calls += 1;
                    if !self
                        .result
                        .tools_used
                        .iter()
                        .any(|name| name == tool.tool.name())
                    {
                        self.result.tools_used.push(tool.tool.name().into());
                    }
                    self.result.messages.push(message.clone());
                    return Ok(Some(message));
                }
                if let Some(mut message) = self.open_blocks.remove(&index).ok_or(invalid)? {
                    message.stream_complete = Some(true);
                    message.stream_mode = StreamMode::Snapshot;
                    if message.visible() {
                        self.result.messages.push(message.clone());
                        return Ok(Some(message));
                    }
                }
            }
            "message_delta" => {
                self.observe_usage(&payload["usage"], true);
                if let Some(reason) = payload["delta"]["stop_reason"].as_str() {
                    if self
                        .finish_reason
                        .as_deref()
                        .is_some_and(|previous| previous != reason)
                    {
                        return Err(invalid);
                    }
                    self.finish_reason = Some(reason.to_owned());
                }
            }
            "message_stop" => {
                if !self.open_blocks.is_empty()
                    || !self.open_tools.is_empty()
                    || self.finish_reason.is_none()
                {
                    return Err(invalid);
                }
                self.terminal = true;
                if self.input_reported && self.final_output_reported {
                    self.result.usage.token_quality = UsageQuality::Exact;
                }
                let tool_count = self.result.usage.tool_calls;
                let completed = match self.finish_reason.as_deref() {
                    Some("end_turn" | "stop_sequence") => tool_count == 0,
                    Some("tool_use") => tool_count != 0,
                    _ => false,
                };
                if completed {
                    self.result.result = self
                        .result
                        .messages
                        .iter()
                        .filter(|message| message.tool_name.is_none())
                        .map(|message| message.content.as_str())
                        .collect::<Vec<_>>()
                        .join("");
                } else {
                    self.result.fail(InferenceError::InvalidOutput(
                        "The Claude upstream did not complete its response.",
                    ));
                }
            }
            _ => {}
        }
        Ok(None)
    }

    pub(super) fn is_terminal(&self) -> bool {
        self.terminal
    }

    pub(super) fn preserve_partial(&mut self) {
        for mut message in std::mem::take(&mut self.open_blocks)
            .into_values()
            .flatten()
        {
            if message.visible() {
                message.stream_complete = Some(false);
                message.stream_mode = StreamMode::Snapshot;
                self.result.messages.push(message);
            }
        }
    }

    fn observe_usage(&mut self, fields: &Value, message_delta: bool) {
        let usage = &mut self.result.usage;
        self.input_reported |= fields["input_tokens"].as_u64().is_some();
        self.final_output_reported |= message_delta && fields["output_tokens"].as_u64().is_some();
        if [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .into_iter()
        .any(|key| fields[key].as_u64().is_some())
        {
            usage.token_quality = UsageQuality::Partial;
        }
        // Anthropic reports cache reads and writes beside uncached input,
        // while the common Rig usage includes both in the total input.
        let old_uncached = usage.input_tokens.saturating_sub(
            usage
                .cache_read_tokens
                .saturating_add(usage.cache_write_tokens),
        );
        if let Some(read) = fields["cache_read_input_tokens"].as_u64() {
            usage.cache_read_tokens = read;
        }
        if let Some(write) = fields["cache_creation_input_tokens"].as_u64() {
            usage.cache_write_tokens = write;
        }
        usage.input_tokens = fields["input_tokens"]
            .as_u64()
            .unwrap_or(old_uncached)
            .saturating_add(usage.cache_read_tokens)
            .saturating_add(usage.cache_write_tokens);
        if let Some(output) = fields["output_tokens"].as_u64() {
            usage.output_tokens = output;
        }
        if let Some(reasoning) = fields["output_tokens_details"]["thinking_tokens"].as_u64() {
            usage.reasoning_tokens = reasoning;
        }
    }
}

pub(super) fn encode_frame(frame: &SseEvent) -> String {
    let mut buffer = format!("event: {}\n", frame.event);
    for line in frame.data.lines() {
        buffer.push_str("data: ");
        buffer.push_str(line);
        buffer.push('\n');
    }
    buffer.push('\n');
    buffer
}
