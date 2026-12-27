//! Virtual SDK MCP server for Deep directory reads or Work Console commands.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::process::ChildStdin;
use uuid::Uuid;

use crate::{
    app::{
        conversation::{
            approval_wait::{
                DirectoryCall, TeamListCall, TeamMembersCall, reserve_agents_and_park_with_tape,
                reserve_members_and_park_with_tape, reserve_scoped_and_park_with_tape,
            },
            deep_tools::{DeepTeamDirectory, valid_call_id},
            inference::DeepClaim,
        },
        harness::contracts::{
            AIMessage, InferenceError, InferenceOrigin, InferenceRequest, MessageType, StreamMode,
        },
        mcp::native::console::work::{WorkTool, WorkTools},
        services::team_directory::{DirectoryRead, DirectoryReads, PolicyScope},
    },
    core::params::crypto::Encryption,
};

use super::{PendingToolSession, refuse_callback, wire::send_frame};

pub(super) const MCP_CONFIG: &str = r#"{"mcpServers":{"galaris":{"type":"sdk","name":"galaris"}}}"#;
const HOOK: &str = "galaris-team-directory";
const CAPTURE_INTERVAL: Duration = Duration::from_millis(20);
type LiveTranscript<'a> = (&'a Path, Uuid, &'a mut super::RunningClaude);

/// Host-side proof that the callback committed the approval wait. The SDK
/// never receives the decision identifier.
#[derive(Clone, Default)]
pub(crate) struct ApprovalReceipt(Arc<OnceLock<Uuid>>);

impl ApprovalReceipt {
    pub(crate) fn request_id(&self) -> Option<Uuid> {
        self.0.get().copied()
    }
}

pub(crate) struct DirectoryProposal {
    pool: PgPool,
    encryption: Arc<Encryption>,
    claim: DeepClaim,
    scope: PolicyScope,
    read: DirectoryRead,
    enabled_list: Option<DeepTeamDirectory>,
    receipt: ApprovalReceipt,
}

impl DirectoryProposal {
    #[cfg(test)]
    pub(crate) fn new(
        pool: PgPool,
        encryption: Arc<Encryption>,
        claim: DeepClaim,
        scope: PolicyScope,
        receipt: ApprovalReceipt,
    ) -> Self {
        Self::new_for(
            pool,
            encryption,
            claim,
            scope,
            DirectoryRead::List,
            None,
            receipt,
        )
    }

    pub(crate) fn new_for(
        pool: PgPool,
        encryption: Arc<Encryption>,
        claim: DeepClaim,
        scope: PolicyScope,
        read: DirectoryRead,
        enabled_list: Option<DeepTeamDirectory>,
        receipt: ApprovalReceipt,
    ) -> Self {
        Self {
            pool,
            encryption,
            claim,
            scope,
            read,
            enabled_list,
            receipt,
        }
    }

    async fn park(
        &self,
        provider_id: String,
        arguments: Map<String, Value>,
        transcript: Option<LiveTranscript<'_>>,
    ) -> Result<(), InferenceError> {
        // The CLI is still waiting for its callback reply. Capture its exact
        // assistant tool invocation before replying or retiring the lease.
        let tape = capture_proposal(
            transcript.ok_or(InferenceError::Forbidden)?,
            self.read,
            &provider_id,
            &arguments,
        )
        .await?;
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| InferenceError::Storage)?;
        let id = match self.read {
            DirectoryRead::List => {
                reserve_scoped_and_park_with_tape(
                    &mut transaction,
                    &self.encryption,
                    &self.claim,
                    self.scope,
                    TeamListCall {
                        provider_id,
                        arguments,
                    },
                    tape,
                )
                .await?
            }
            DirectoryRead::Members => {
                reserve_members_and_park_with_tape(
                    &mut transaction,
                    &self.encryption,
                    &self.claim,
                    self.scope,
                    TeamMembersCall {
                        provider_id,
                        arguments,
                    },
                    tape,
                )
                .await?
            }
            DirectoryRead::Agents => {
                reserve_agents_and_park_with_tape(
                    &mut transaction,
                    &self.encryption,
                    &self.claim,
                    self.scope,
                    DirectoryCall {
                        provider_id,
                        arguments,
                    },
                    tape,
                )
                .await?
            }
        };
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        self.receipt.0.get_or_init(|| id);
        Ok(())
    }
}

async fn capture_proposal(
    (workspace, session_id, process): LiveTranscript<'_>,
    read: DirectoryRead,
    provider_id: &str,
    arguments: &Map<String, Value>,
) -> Result<PendingToolSession, InferenceError> {
    if !DirectoryRead::APPROVAL_TOOLS.contains(&read) {
        return Err(InferenceError::Forbidden);
    }
    loop {
        if let Some(tape) =
            PendingToolSession::capture_ready(workspace, session_id, read, provider_id, arguments)?
        {
            return Ok(tape);
        }
        tokio::select! {
            exited = process.child.wait() => {
                if exited.is_ok() {
                    process.process_group = None;
                }
                // One last read after the writer closed. A missing or
                // malformed invocation can never authorize a different call.
                return PendingToolSession::capture_for(
                    workspace, session_id, read, provider_id, arguments,
                );
            }
            _ = tokio::time::sleep(CAPTURE_INTERVAL) => {}
        }
    }
}

#[derive(Clone)]
pub(super) enum Allowed {
    Directory(DirectoryReads),
    Work(std::sync::Arc<std::collections::BTreeSet<String>>),
}

impl From<DirectoryReads> for Allowed {
    fn from(reads: DirectoryReads) -> Self { Self::Directory(reads) }
}

impl Allowed {
    pub(super) fn contains(&self, name: &str) -> bool {
        match self {
            Self::Directory(reads) => DirectoryRead::from_wire_name(name).is_some_and(|read|reads.contains(read)),
            Self::Work(names) => names.contains(name),
        }
    }

    fn admit(self, name: &str, input:&Value) -> Option<String> {
        if !self.contains(name) { return None; }
        match self {
            Self::Directory(_) => DirectoryRead::from_wire_name(name)
                .filter(|read|read.valid_arguments(input)).map(|read|read.name().to_owned()),
            Self::Work(_) => WorkTool::from_wire_name(name)
                .filter(|tool|tool.valid_arguments(input)).map(|tool|tool.name().to_owned()),
        }
    }

    pub(super) fn wire_names(self) -> Vec<String> {
        match self {
            Self::Directory(reads) => reads.iter().map(|read|read.wire_name().into()).collect(),
            Self::Work(names) => names.iter().cloned().collect(),
        }
    }

}

impl MountedTools {
    fn definitions(&self) -> Vec<Value> {
        if let Self::Deep(tools) = self {
            return tools.entries.iter().map(|tool| json!({
                "name":tool.name,"description":tool.description,"inputSchema":tool.schema,
            })).collect();
        }
        if let Self::Work(work) = self {
            return work.definitions().map(|tool| json!({
                "name":tool.name,"description":tool.description,"inputSchema":tool.schema,
            })).collect();
        }
        match self.allowed() {
            Allowed::Directory(reads) => reads.iter().map(|read|json!({
                "name":read.name(),"description":read.description(),"inputSchema":read.schema(),
            })).collect(),
            Allowed::Work(_) => unreachable!(),
        }
    }
}

pub(super) enum MountedTools {
    Deep(Box<crate::app::conversation::deep_tools::native::DeepTools>),
    Work(Box<WorkTools>),
    Enabled {
        list: Option<DeepTeamDirectory>,
        members: Option<DeepTeamDirectory>,
        agents: Option<DeepTeamDirectory>,
    },
    Propose(DirectoryProposal),
}

impl MountedTools {
    pub(super) fn permits(&self, request: &InferenceRequest, retains_session: bool) -> bool {
        match self {
            Self::Deep(tools) => tools.permits(request),
            Self::Work(work) => !retains_session && work.permits(request),
            Self::Enabled { .. } => matches!(request.origin, InferenceOrigin::Deep { .. }),
            Self::Propose(proposal) => {
                retains_session
                    && proposal.claim.origin() == request.origin
                    && proposal.claim.submission_id == request.run_id
                    && proposal.claim.model_id == request.llm_id
            }
        }
    }

    pub(super) fn request_limit(&self) -> u32 {
        match self {
            Self::Deep(tools) => tools.request_limit(),
            Self::Work(work) => work.request_limit(),
            Self::Enabled {
                list,
                members,
                agents,
            } => list
                .as_ref()
                .or(members.as_ref())
                .or(agents.as_ref())
                .map_or(1, DeepTeamDirectory::request_limit),
            Self::Propose(proposal) => proposal.claim.request_limit.unwrap_or(1),
        }
    }

    pub(super) fn allowed(&self) -> Allowed {
        let (list, members, agents) = match self {
            Self::Deep(tools) => return Allowed::Work(std::sync::Arc::new(tools.entries.iter()
                .map(|d| format!("mcp__galaris__{}", d.name)).collect())),
            Self::Work(work) => return Allowed::Work(std::sync::Arc::new(work.definitions().map(|d| format!("mcp__galaris__{}", d.name)).collect())),
            Self::Enabled {
                list,
                members,
                agents,
            } => (list, members, agents),
            Self::Propose(proposal) => {
                let mut reads = match proposal.read {
                    DirectoryRead::List => DirectoryReads::LIST,
                    DirectoryRead::Members => DirectoryReads::MEMBERS,
                    DirectoryRead::Agents => DirectoryReads::AGENTS,
                };
                if proposal.enabled_list.is_some() {
                    reads.insert(DirectoryRead::List);
                }
                return reads.into();
            }
        };
        let mut reads = DirectoryReads::NONE;
        if list.is_some() {
            reads.insert(DirectoryRead::List);
        }
        if members.is_some() {
            reads.insert(DirectoryRead::Members);
        }
        if agents.is_some() {
            reads.insert(DirectoryRead::Agents);
        }
        reads.into()
    }
}

pub(super) enum CallbackOutcome {
    Failed(InferenceError),
    Continue(Option<AIMessage>),
    Parked,
}

pub(super) fn hooks() -> Value {
    json!({"PreToolUse": [{"matcher": null, "hookCallbackIds": [HOOK], "onFailure": "block"}]})
}

#[derive(Default)]
pub(super) struct ToolCallbacks {
    proposals: HashMap<String, (String, Map<String, Value>)>,
    dispatched: HashSet<String>,
    historical: HashSet<String>,
    callback_ids: HashSet<String>,
    pub(super) recorded: u64,
}

impl ToolCallbacks {
    pub(super) fn with_history(ids: impl IntoIterator<Item = String>) -> Self {
        Self {
            historical: ids.into_iter().collect(),
            ..Self::default()
        }
    }

    pub(super) async fn respond(
        &mut self,
        writer: &mut ChildStdin,
        frame: &Value,
        directory: &MountedTools,
        prompt_sent: bool,
        transcript: Option<LiveTranscript<'_>>,
    ) -> Result<CallbackOutcome, InferenceError> {
        let id = self.reserve_callback_id(frame)?;
        let request = &frame["request"];
        let (body, outcome) = match request["subtype"].as_str() {
            Some("hook_callback") if request["callback_id"] == HOOK => {
                let decision = self.pre_tool(request, prompt_sent, directory.allowed());
                // A Deep read and its receipt share one stream. Do not announce
                // denied hooks, approval proposals or Work calls as running.
                let start = if decision == json!({}) {
                    self.read_started(request, directory)
                } else {
                    None
                };
                (decision, CallbackOutcome::Continue(start))
            }
            Some("mcp_message") if request["server_name"] == "galaris" => {
                let (message, event) = self
                    .mcp(&request["message"], directory, prompt_sent, transcript)
                    .await;
                (json!({"mcp_response": message}), event)
            }
            _ => {
                refuse_callback(writer, frame).await?;
                return Ok(CallbackOutcome::Continue(None));
            }
        };
        let reply = json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": id, "response": body,
        }});
        // The caller retires the CLI immediately after parking. No reply
        // can contribute to the already committed wait or its successor.
        if !matches!(outcome, CallbackOutcome::Parked) {
            send_frame(writer, &reply).await?;
        }
        Ok(outcome)
    }

    fn reserve_callback_id<'a>(&mut self, frame: &'a Value) -> Result<&'a str, InferenceError> {
        let id = frame["request_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(InferenceError::Protocol(
                "Invalid Claude callback identifier.",
            ))?;
        if !self.callback_ids.insert(id.into()) {
            return Err(InferenceError::Protocol(
                "Invalid Claude callback sequence.",
            ));
        }
        Ok(id)
    }

    fn read_started(&self, request: &Value, directory: &MountedTools) -> Option<AIMessage> {
        let id = request["tool_use_id"].as_str()?;
        let (name, _) = self.proposals.get(id)?;
        match directory {
            MountedTools::Enabled { .. } | MountedTools::Deep(_) => {}
            MountedTools::Propose(proposal) if name == DirectoryRead::List.name()
                && proposal.read != DirectoryRead::List && proposal.enabled_list.is_some() => {}
            _ => return None,
        }
        Some(AIMessage {
            message_type: MessageType::Tool,
            tool_name: Some(name.clone()),
            tool_arguments: Some(Map::new()),
            tool_call_external_id: Some(id.to_owned()),
            stream_mode: StreamMode::Snapshot,
            stream_complete: Some(false),
            ..AIMessage::text(String::new(), format!("tool:{id}"))
        })
    }

    fn pre_tool(&mut self, request: &Value, prompt_sent: bool, allowed: impl Into<Allowed>) -> Value {
        let event = &request["input"];
        if prompt_sent
            && event["hook_event_name"] == "PreToolUse"
            && let Some(read) = event["tool_name"]
                .as_str()
                .and_then(|name| allowed.into().admit(name, &event["tool_input"]))
            && let Some(id) = request["tool_use_id"]
                .as_str()
                .filter(|id| valid_call_id(id))
            && event["tool_use_id"] == id
            && !self.proposals.contains_key(id)
            && !self.dispatched.contains(id)
            && !self.historical.contains(id)
            && let Some(arguments) = event["tool_input"].as_object()
        {
            self.proposals.insert(id.into(), (read, arguments.clone()));
            return json!({});
        }
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse", "permissionDecision": "deny",
            "permissionDecisionReason": "Galaris did not admit this invocation."
        }})
    }

    fn take_call(
        &mut self,
        request: &Value,
        prompt_sent: bool,
    ) -> Option<(String, String, Map<String, Value>)> {
        let params = &request["params"];
        let read = params["name"].as_str()?;
        let id = params["_meta"]["claudecode/toolUseId"]
            .as_str()
            .filter(|id| valid_call_id(id))?;
        if !prompt_sent || self.dispatched.contains(id) || self.historical.contains(id) {
            return None;
        }
        let arguments = match params.get("arguments") {
            Some(value) => value.as_object()?.clone(),
            None => Map::new(),
        };
        let (expected, observed) = self.proposals.get(id)?;
        if *expected != read || *observed != arguments {
            return None;
        }
        let (name, _) = self.proposals.remove(id)?;
        self.dispatched.insert(id.into());
        Some((name, id.into(), arguments))
    }

    async fn mcp(
        &mut self,
        request: &Value,
        directory: &MountedTools,
        prompt_sent: bool,
        transcript: Option<LiveTranscript<'_>>,
    ) -> (Value, CallbackOutcome) {
        let id = &request["id"];
        if request["jsonrpc"] != "2.0" || (!id.is_null() && !id.is_number() && !id.is_string()) {
            return (
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "Invalid MCP request."}}),
                CallbackOutcome::Continue(None),
            );
        }
        let result = match request["method"].as_str() {
            Some("initialize") if !id.is_null() => json!({
                "protocolVersion": request["params"]["protocolVersion"].as_str().filter(|version| matches!(
                    *version, "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                )).unwrap_or("2025-11-25"),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "galaris", "version": "1.0.0"},
            }),
            Some("notifications/initialized") if id.is_null() => json!({}),
            Some("ping") if !id.is_null() => json!({}),
            Some("tools/list") if !id.is_null() => {
                json!({"tools": directory.definitions()})
            }
            Some("tools/call") if !id.is_null() => {
                let Some((read, call_id, args)) = self.take_call(request, prompt_sent) else {
                    return (
                        mcp_reply(
                            id,
                            tool_result("This call did not match a Galaris invocation.", true),
                        ),
                        CallbackOutcome::Continue(None),
                    );
                };
                if let MountedTools::Deep(tools) = directory {
                    let (content, rejected) =
                        match Box::pin(tools.execute(&call_id, &read, args)).await {
                            Ok(receipt) => receipt,
                            Err(error) => {
                                return (
                                    mcp_reply(id, tool_result("Tool execution interrupted.", true)),
                                    CallbackOutcome::Failed(error),
                                );
                            }
                        };
                    self.recorded += 1;
                    let message = AIMessage {
                        message_type: MessageType::Tool,
                        tool_name: Some(read),
                        tool_result: Some(Map::new()),
                        tool_call_external_id: Some(call_id.clone()),
                        stream_mode: StreamMode::Snapshot,
                        stream_complete: Some(true),
                        success: !rejected,
                        ..AIMessage::text(String::new(), format!("tool:{call_id}"))
                    };
                    return (
                        mcp_reply(id, tool_result(&content, rejected)),
                        CallbackOutcome::Continue(Some(message)),
                    );
                }
                if let MountedTools::Work(work) = directory {
                    let result = match WorkTool::from_name(&read) {
                        Some(tool) => Box::pin(work.execute(tool, call_id, args)).await,
                        None => Err(InferenceError::Forbidden),
                    };
                    let (content, rejected) = match result {
                        Ok(outcome) => outcome,
                        Err(error) => return (mcp_reply(id, tool_result("The Work tool was interrupted.", true)), CallbackOutcome::Failed(error)),
                    };
                    self.recorded += 1;
                    // Private shell input and output stay in the sealed Work
                    // checkpoint. Only the tool identity is safe to stream.
                    return (mcp_reply(id, tool_result(&content, rejected)), CallbackOutcome::Continue(None));
                }
                let Some(read) = DirectoryRead::from_name(&read) else {
                    return (mcp_reply(id, tool_result("Invalid directory call.", true)),CallbackOutcome::Failed(InferenceError::Forbidden));
                };
                let directory = match directory {
                    MountedTools::Work(_) | MountedTools::Deep(_) => unreachable!(),
                    MountedTools::Enabled {
                        list,
                        members,
                        agents,
                    } => match read {
                        DirectoryRead::List => list.as_ref(),
                        DirectoryRead::Members => members.as_ref(),
                        DirectoryRead::Agents => agents.as_ref(),
                    },
                    MountedTools::Propose(proposal)
                        if read == DirectoryRead::List
                            && proposal.read != DirectoryRead::List =>
                    {
                        proposal.enabled_list.as_ref()
                    }
                    MountedTools::Propose(proposal) => {
                        let proposed = if read == proposal.read {
                            proposal.park(call_id, args, transcript).await
                        } else {
                            Err(InferenceError::Forbidden)
                        };
                        let (message, outcome) = match proposed {
                            Ok(()) => (
                                "This team directory read is awaiting approval.",
                                CallbackOutcome::Parked,
                            ),
                            Err(InferenceError::BudgetExhausted) => (
                                "The Deep tool budget is exhausted.",
                                CallbackOutcome::Continue(None),
                            ),
                            Err(_) => (
                                "This team directory read is no longer available.",
                                CallbackOutcome::Continue(None),
                            ),
                        };
                        return (mcp_reply(id, tool_result(message, true)), outcome);
                    }
                };
                let Some(directory) = directory else {
                    return (
                        mcp_reply(
                            id,
                            tool_result("This team directory read is no longer available.", true),
                        ),
                        CallbackOutcome::Continue(None),
                    );
                };
                let result = directory.execute(&call_id, args.clone()).await;
                let (content, success, tool_result_map) = match result {
                    Ok(outcome) => {
                        self.recorded += 1;
                        let success = outcome.succeeded();
                        let content = outcome.content();
                        let data = if success {
                            serde_json::from_str(content).ok()
                        } else {
                            None
                        };
                        (content.to_owned(), success, data)
                    }
                    Err(InferenceError::BudgetExhausted) => {
                        ("The Deep tool budget is exhausted.".into(), false, None)
                    }
                    Err(_) => (
                        "This team directory read is no longer available.".into(),
                        false,
                        None,
                    ),
                };
                let message = AIMessage {
                    message_type: MessageType::Tool,
                    tool_name: Some(read.name().into()),
                    tool_arguments: Some(args),
                    tool_result: tool_result_map,
                    tool_call_external_id: Some(call_id.clone()),
                    stream_mode: StreamMode::Snapshot,
                    stream_complete: Some(true),
                    success,
                    ..AIMessage::text(content.clone(), format!("tool:{call_id}"))
                };
                return (
                    mcp_reply(id, tool_result(&content, !success)),
                    CallbackOutcome::Continue(Some(message)),
                );
            }
            _ => {
                return (
                    json!({"jsonrpc": "2.0", "id": id, "error": {
                        "code": -32601, "message": "This MCP method is unavailable."
                    }}),
                    CallbackOutcome::Continue(None),
                );
            }
        };
        (mcp_reply(id, result), CallbackOutcome::Continue(None))
    }
}

fn mcp_reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::services::team_directory;

    #[test]
    fn denied_guarded_proposal_has_no_effect_and_can_be_followed_by_text() {
        use super::super::wire::{ClaudeTrace, requests_unadmitted_tools};
        let mut state = ToolCallbacks::default();
        let allowed: Allowed = DirectoryReads::LIST.into();
        let mut trace = ClaudeTrace::new(Uuid::new_v4(), allowed.clone(), false, true);
        let block = json!({"type":"tool_use","id":"outside","name":"Write","input":{}});
        let frame = json!({"message":{"content":[block]}});
        assert!(requests_unadmitted_tools(&frame, &allowed, false));
        assert!(!requests_unadmitted_tools(&frame, &allowed, true));
        assert!(
            trace
                .partial(&json!({"event":{"type":"content_block_start","index":1,
            "content_block":block}}))
                .unwrap()
                .is_none()
        );
        let hook = json!({"tool_use_id":"outside","input":{
            "hook_event_name":"PreToolUse","tool_name":"Write","tool_use_id":"outside","tool_input":{}
        }});
        let decision = state.pre_tool(&hook, true, allowed);
        assert_eq!(decision["hookSpecificOutput"]["permissionDecision"], "deny");
        let request = json!({"params":{"name":"Write","_meta":{"claudecode/toolUseId":"outside"}}});
        assert!(state.take_call(&request, true).is_none());
        assert_eq!(state.recorded, 0);
        let terminal = json!({"type":"result","subtype":"success","is_error":false,
            "result":"Synthetic explanation of the denied request"});
        assert_eq!(trace.terminal(&terminal).unwrap().text, terminal["result"]);
    }

    #[test]
    fn callbacks_and_proposals_follow_the_run_instead_of_local_counts() {
        let mut state = ToolCallbacks::default();
        for number in 0..257 {
            let id = format!("clé:{number}:{}", "v".repeat(501));
            let hook = json!({"request_id":id, "tool_use_id":id, "input":{
                "hook_event_name":"PreToolUse","tool_name":team_directory::WIRE_NAME,
                "tool_use_id":id,"tool_input":{}
            }});
            assert_eq!(state.reserve_callback_id(&hook).unwrap(), id);
            assert!(state.reserve_callback_id(&hook).is_err());
            assert_eq!(state.pre_tool(&hook, true, DirectoryReads::LIST), json!({}));
            let request = json!({"params":{"name":team_directory::NAME,
                "_meta":{"claudecode/toolUseId":id},"arguments":{}}});
            assert_eq!(state.take_call(&request, true).unwrap().1, id);
            assert!(state.take_call(&request, true).is_none());
        }
        assert!(
            state
                .reserve_callback_id(&json!({"request_id":""}))
                .is_err()
        );
    }

    #[test]
    fn callback_requires_the_exact_observed_tool_arguments_once() {
        let mut state = ToolCallbacks::default();
        let hook = json!({"tool_use_id": "toolu_admitted", "input": {
            "hook_event_name": "PreToolUse", "tool_name": team_directory::WIRE_NAME,
            "tool_use_id": "toolu_admitted", "tool_input": {"search": "Team", "limit": 2},
        }});
        let request = json!({"params": {"name": team_directory::NAME, "arguments": {"limit": 2, "search": "Team"},
            "_meta": {"claudecode/toolUseId": "toolu_admitted"}}});
        let mut history = ToolCallbacks::with_history(["toolu_admitted".to_owned()]);
        assert_ne!(
            history.pre_tool(&hook, true, DirectoryReads::LIST),
            json!({})
        );
        assert!(history.take_call(&request, true).is_none());
        assert!(state.take_call(&request, true).is_none());
        assert_ne!(
            state.pre_tool(&hook, false, DirectoryReads::LIST),
            json!({})
        );
        assert_eq!(state.pre_tool(&hook, true, DirectoryReads::LIST), json!({}));
        let mut changed = request.clone();
        changed["params"]["arguments"]["limit"] = json!(3);
        assert!(state.take_call(&changed, true).is_none());
        changed = request.clone();
        changed["params"]["name"] = json!("team_members");
        assert!(state.take_call(&changed, true).is_none());
        assert!(state.take_call(&request, true).is_some());
        assert!(state.take_call(&request, true).is_none());
    }
}
