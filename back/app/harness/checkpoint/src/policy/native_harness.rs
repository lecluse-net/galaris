//! Validate durable Task, Deep, and Voice journals before allowing reconciliation.

use std::collections::{HashMap, HashSet};

use fernet::Fernet;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Assessment, Envelope, State, canonical_uuid};

const UNSAFE_TASK: &str = "The Rust run has no durable read or final result to resume.";
const UNSAFE_DEEP: &str = "The Rust Deep checkpoint has an unresolved effect or invalid binding.";
const UNSAFE_VOICE: &str = "The Rust Voice checkpoint has an unresolved effect or invalid binding.";

type Object = Map<String, Value>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    agent_id: u64,
    #[serde(rename = "model_id")]
    model: u64,
    model_code: String,
    wire_model: Option<String>,
    reasoning_effort: Option<String>,
    attempt_id: String,
    run_id: String,
    request_limit: Option<usize>,
    task_id: Option<String>,
    executor_profile_effort: Option<String>,
    session_id: Option<String>,
    round_id: Option<String>,
    driver_code: Option<String>,
    audio: Option<bool>,
}

impl Origin {
    fn bound(&self, run: &str) -> bool {
        self.run_id == run
            && canonical_uuid(run)
            && canonical_uuid(&self.attempt_id)
            && self.agent_id > 0
            && self.model > 0
            && !self.model_code.is_empty()
            && self
                .wire_model
                .as_ref()
                .is_none_or(|model| !model.is_empty())
            && self.request_limit != Some(0)
            && (self.reasoning_effort.as_deref().is_none_or(|effort| {
                matches!(
                    effort,
                    "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
            }))
    }

    fn task(&self, run: &str, task: Option<&str>) -> bool {
        self.bound(run)
            && self.session_id.is_none()
            && self.round_id.is_none()
            && self.driver_code.is_none()
            && self.audio.is_none()
            && self
                .task_id
                .as_deref()
                .is_some_and(|id| canonical_uuid(id) && task.is_none_or(|owner| owner == id))
            && self
                .executor_profile_effort
                .as_deref()
                .is_none_or(|effort| matches!(effort, "standard" | "high"))
    }

    fn deep(&self, run: &str, session: Option<&str>) -> bool {
        self.bound(run)
            && self.task_id.is_none()
            && self.executor_profile_effort.is_none()
            && self.round_id.is_none()
            && self.driver_code.is_none()
            && self.audio.is_none()
            && self
                .session_id
                .as_deref()
                .is_some_and(|id| canonical_uuid(id) && session.is_none_or(|owner| owner == id))
    }

    fn voice(&self, envelope: &Envelope<'_>) -> bool {
        self.bound(envelope.runtime)
            && self.task_id.is_none()
            && self.executor_profile_effort.is_none()
            && self.session_id.is_none()
            && self.round_id.as_deref() == Some(envelope.runtime)
            && self.driver_code.as_deref() == Some(envelope.driver)
            && self.audio == Some(true)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Policy {
    #[default]
    Read,
    Idempotent,
    NonIdempotent,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Protocol {
    Chat,
    #[default]
    Responses,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    call_id: String,
    name: String,
    #[serde(rename = "arguments")]
    _arguments: Object,
}

impl Call {
    fn valid(&self) -> bool {
        (1..=128).contains(&self.call_id.chars().count()) && !self.name.is_empty()
    }
}

#[derive(Deserialize)]
struct Receipt {
    call: Call,
    operation_id: String,
    content: Option<String>,
    authorization_id: Option<String>,
    #[serde(rename = "continuation")]
    _continuation: Option<String>,
}

impl Receipt {
    fn valid(&self) -> bool {
        self.call.valid()
            && canonical_uuid(&self.operation_id)
            && self.authorization_id.as_deref().is_none_or(canonical_uuid)
    }
}

#[derive(Deserialize)]
struct TaskReceipt {
    #[serde(flatten)]
    receipt: Receipt,
    #[serde(default)]
    policy: Policy,
    #[serde(default)]
    waiting: bool,
    #[serde(rename = "authorized", default)]
    _authorized: bool,
    #[serde(rename = "wait_for_children", default)]
    _wait_for_children: bool,
}

#[derive(Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum DeepStatus {
    #[default]
    Started,
    WaitingForAuthorization,
    Completed,
}

#[derive(Deserialize)]
struct DeepReceipt {
    #[serde(flatten)]
    receipt: Receipt,
    policy: Policy,
    #[serde(default)]
    status: DeepStatus,
    #[serde(rename = "success", default)]
    _success: bool,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct Entry<T> {
    id: String,
    attempt_id: String,
    #[serde(default)]
    receipts: Vec<T>,
}

fn valid_entries<T>(entries: &[Entry<T>], limit: usize) -> bool {
    let mut ids = HashSet::new();
    entries.len() <= limit
        && entries.iter().all(|entry| {
            canonical_uuid(&entry.id) && canonical_uuid(&entry.attempt_id) && ids.insert(&entry.id)
        })
}

fn valid_receipts<'a>(
    receipts: impl Iterator<Item = &'a Receipt>,
    limit: usize,
    unique_operations: bool,
) -> bool {
    let mut calls = HashSet::new();
    let mut operations = HashSet::new();
    receipts.enumerate().all(|(index, receipt)| {
        index < limit
            && receipt.valid()
            && calls.insert(&receipt.call.call_id)
            && (!unique_operations || operations.insert(&receipt.operation_id))
    })
}

#[derive(Deserialize)]
struct Skill {
    #[serde(rename = "identity")]
    _identity: SkillIdentity,
    #[serde(rename = "description")]
    _description: String,
    #[serde(rename = "guide")]
    _guide: Option<String>,
}

#[derive(Deserialize)]
struct SkillIdentity {
    #[serde(rename = "id")]
    _id: String,
    #[serde(rename = "code")]
    _code: String,
    #[serde(rename = "owner_agent_id")]
    _owner: Option<i64>,
    #[serde(rename = "package_id")]
    _package: Option<i64>,
    #[serde(rename = "eager")]
    _eager: bool,
}

#[derive(Deserialize)]
struct TaskLoop {
    origin: Origin,
    #[serde(rename = "provider_id")]
    _provider_id: i64,
    #[serde(rename = "provider_url")]
    _provider_url: String,
    #[serde(rename = "model_name")]
    _model_name: String,
    #[serde(rename = "protocol", default)]
    _protocol: Protocol,
    #[serde(rename = "prompt")]
    _prompt: String,
    #[serde(rename = "instructions")]
    _instructions: String,
    #[serde(rename = "tools")]
    _tools: Vec<Object>,
    #[serde(default)]
    policies: HashMap<String, Policy>,
    #[serde(default)]
    external_reads: HashMap<String, String>,
    skills: Option<Vec<Skill>>,
    request_limit: usize,
    tool_limit: usize,
    #[serde(default)]
    inferences: Vec<Entry<TaskReceipt>>,
}

impl TaskLoop {
    fn valid(&self, envelope: &Envelope<'_>, task: Option<&str>, version: i64) -> bool {
        let mounted = version == 3;
        let skills_only = version == 4;
        let sealed = mounted || skills_only;
        let has_skills = self
            .skills
            .as_ref()
            .is_some_and(|skills| !skills.is_empty());
        let receipts = || self.inferences.iter().flat_map(|entry| &entry.receipts);
        if !self.origin.task(envelope.runtime, task)
            || self.request_limit == 0
            || self.tool_limit == 0
            || !valid_entries(&self.inferences, self.request_limit)
            || !valid_receipts(
                receipts().map(|item| &item.receipt),
                self.tool_limit,
                sealed,
            )
            || self
                .external_reads
                .keys()
                .any(|name| !mounted || self.policies.get(name) != Some(&Policy::Read))
        {
            return false;
        }
        if !sealed {
            return self.policies.is_empty()
                && !has_skills
                && receipts().all(|item| {
                    item.receipt.content.is_some()
                        && matches!(
                            item.receipt.call.name.as_str(),
                            "task_get" | "file_info" | "file_read"
                        )
                });
        }
        if self.policies.is_empty()
            || (skills_only
                && (!has_skills || self.policies.values().any(|policy| *policy != Policy::Read)))
        {
            return false;
        }
        let tail = self
            .inferences
            .last()
            .and_then(|entry| entry.receipts.last());
        let mut open = None;
        for item in receipts() {
            if self.policies.get(&item.receipt.call.name) != Some(&item.policy)
                || (item.waiting
                    && (item.receipt.authorization_id.is_none() || item.receipt.content.is_some()))
            {
                return false;
            }
            if item.receipt.content.is_none() {
                if tail.is_none_or(|last| !std::ptr::eq(last, item)) {
                    return false;
                }
                open = Some(item);
            }
        }
        envelope.status != "waiting_for_authorization" || open.is_some_and(|item| item.waiting)
    }
}

#[derive(Deserialize)]
struct RecordedRead {
    tool_name: String,
    status: String,
    task_uri: String,
    operation_id: String,
    provider_call_id: String,
    gateway_call_id: String,
    origin: Origin,
    result: ReadResult,
}

#[derive(Deserialize)]
struct ReadResult {
    status: String,
    resource_uri: String,
    task_status: String,
}

impl RecordedRead {
    fn valid(&self, run: &str, task: Option<&str>) -> bool {
        self.origin.task(run, task)
            && self.tool_name == "task_get"
            && self.status == "completed"
            && self.result.status == "completed"
            && canonical_uuid(&self.operation_id)
            && canonical_uuid(&self.gateway_call_id)
            && (1..=128).contains(&self.provider_call_id.chars().count())
            && (1..=32).contains(&self.result.task_status.chars().count())
            && self.task_uri
                == format!(
                    "galaris://task/{}",
                    self.origin.task_id.as_deref().unwrap_or_default()
                )
            && self.result.resource_uri == self.task_uri
    }
}

#[derive(Deserialize)]
struct ConversationLoop {
    origin: Origin,
    #[serde(rename = "protocol")]
    _protocol: Protocol,
    #[serde(rename = "model_name")]
    _model_name: String,
    #[serde(rename = "provider_id")]
    _provider_id: i64,
    #[serde(rename = "provider_url")]
    _provider_url: String,
    #[serde(rename = "objective")]
    _objective: String,
    #[serde(rename = "prompt")]
    _prompt: String,
    #[serde(rename = "instructions")]
    _instructions: String,
    #[serde(rename = "history")]
    _history: Vec<Object>,
    #[serde(rename = "tools")]
    _tools: Vec<Object>,
    policies: HashMap<String, Policy>,
    #[serde(default)]
    external_reads: HashMap<String, String>,
    #[serde(rename = "skills")]
    _skills: Option<Vec<Skill>>,
    tool_limit: usize,
    #[serde(rename = "context_metadata")]
    _context_metadata: Object,
    #[serde(rename = "preparation_cost")]
    _preparation_cost: f64,
    #[serde(rename = "preparation_time")]
    _preparation_time: f64,
    #[serde(default)]
    entries: Vec<Entry<DeepReceipt>>,
}

impl ConversationLoop {
    fn valid(&self, envelope: &Envelope<'_>) -> bool {
        let receipts = || self.entries.iter().flat_map(|entry| &entry.receipts);
        let Some(limit) = self.origin.request_limit else {
            return false;
        };
        if !valid_entries(&self.entries, limit)
            || !valid_receipts(receipts().map(|item| &item.receipt), self.tool_limit, true)
            || self
                .external_reads
                .keys()
                .any(|name| self.policies.get(name) != Some(&Policy::Read))
        {
            return false;
        }
        let tail = receipts().last();
        let mut waiting = false;
        for item in receipts() {
            if self.policies.get(&item.receipt.call.name) != Some(&item.policy)
                || (item.status == DeepStatus::Started && item.policy != Policy::Read)
                || (item.status == DeepStatus::Completed) != item.receipt.content.is_some()
            {
                return false;
            }
            if item.status == DeepStatus::WaitingForAuthorization {
                if tail.is_none_or(|last| !std::ptr::eq(last, item))
                    || item.receipt.authorization_id.is_none()
                {
                    return false;
                }
                waiting = true;
            }
        }
        envelope.status
            == if waiting {
                "waiting_for_authorization"
            } else {
                "running"
            }
    }
}

pub(super) fn assess_deep(envelope: &Envelope<'_>, session: Option<&str>) -> Assessment {
    if ConversationLoop::deserialize(&envelope.data["rust_deep_turn"])
        .is_ok_and(|loop_| loop_.origin.deep(envelope.runtime, session) && loop_.valid(envelope))
    {
        Assessment::new(State::Safe, "")
    } else {
        Assessment::new(State::Unsafe, UNSAFE_DEEP)
    }
}

fn assess_voice(envelope: &Envelope<'_>) -> Assessment {
    if envelope.data["version"].as_i64() == Some(5)
        && ConversationLoop::deserialize(&envelope.data["rust_tool_turn"])
            .is_ok_and(|loop_| loop_.origin.voice(envelope) && loop_.valid(envelope))
    {
        Assessment::new(State::Safe, "")
    } else {
        Assessment::new(State::Unsafe, UNSAFE_VOICE)
    }
}

pub(super) fn validate_task_journal(
    envelope: &Envelope<'_>,
    task: &str,
    version: i64,
    document: &Value,
) -> bool {
    TaskLoop::deserialize(document)
        .is_ok_and(|journal| journal.valid(envelope, Some(task), version))
}

pub(super) fn assess(
    envelope: &Envelope<'_>,
    cipher: Option<&Fernet>,
    task: Option<&str>,
) -> Assessment {
    use State::*;
    if envelope.data.get("rust_deep_turn").is_some() {
        return if task.is_none() {
            assess_deep(envelope, None)
        } else {
            Assessment::new(Unsafe, UNSAFE_DEEP)
        };
    }
    if envelope.data.get("rust_tool_turn").is_some() {
        return if task.is_none() {
            assess_voice(envelope)
        } else {
            Assessment::new(Unsafe, UNSAFE_VOICE)
        };
    }
    let valid = match envelope.data["version"].as_i64() {
        Some(1) => {
            return match envelope.status {
                "completed" if envelope.success() => Assessment::new(Safe, ""),
                "running" | "interrupted"
                    if RecordedRead::deserialize(&envelope.data["task_read"])
                        .is_ok_and(|read| read.valid(envelope.runtime, task)) =>
                {
                    Assessment::new(Reconcile, "")
                }
                _ => Assessment::new(Unsafe, UNSAFE_TASK),
            };
        }
        Some(2) => TaskLoop::deserialize(&envelope.data["task_loop"])
            .is_ok_and(|loop_| loop_.valid(envelope, task, 2)),
        Some(version @ (3 | 4)) => envelope.data["sealed_task_loop"]
            .as_str()
            .and_then(|token| cipher?.decrypt(token).ok())
            .and_then(|plain| serde_json::from_slice::<TaskLoop>(&plain).ok())
            .is_some_and(|loop_| loop_.valid(envelope, task, version)),
        _ => false,
    };
    match (valid, envelope.status) {
        (true, "completed") if envelope.success() => Assessment::new(Safe, ""),
        (true, "running" | "interrupted" | "waiting_for_authorization") => {
            Assessment::new(Reconcile, "")
        }
        _ => Assessment::new(Unsafe, UNSAFE_TASK),
    }
}
