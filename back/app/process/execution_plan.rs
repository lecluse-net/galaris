//! Executable subset of the compiled process graph. An admitted
//! token crosses only real nodes and flows. Unsupported graphs never run.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;
use super::bpmn_linear_compiler::{LoopEdge, LoopPause, xpath_boolean, xpath_cases};
pub(super) mod data;
pub(super) use data::plain_data;
pub(super) mod condition;
pub(super) mod iteration;


#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[serde(rename = "int")]
    Integer,
    Float,
    Bool,
    String,
    Date,
    Datetime,
    Array,
    Object,
    #[serde(rename = "File")]
    File,
    #[serde(rename = "Document")]
    Document,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Self::Integer => "int",
            Self::Float => "float",
            Self::Bool => "bool",
            Self::String => "string",
            Self::Date => "date",
            Self::Datetime => "datetime",
            Self::Array => "array",
            Self::Object => "object",
            Self::File => "File",
            Self::Document => "Document",
        }
    }

    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Bool => value.is_boolean(),
            Self::String => value.as_str().is_some_and(|text| !text.contains('\0')),
            Self::Float | Self::Date | Self::Datetime | Self::Array | Self::Object => {
                data::valid(self, value)
            }
            Self::File | Self::Document => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Variable {
    name: String,
    #[serde(rename = "type")]
    kind: Kind,
    nullable: bool,
    mime_type: Option<String>,
    document_format: Option<String>,
    #[serde(skip)]
    file_origin: Option<FileOrigin>,
    #[serde(default)]
    default: Option<Value>,
    #[serde(rename = "label")]
    _label: Option<String>,
    #[serde(rename = "description")]
    _description: Option<String>,
}

// Set only by the compiler, never deserialized from a caller's graph.
#[derive(Clone, Copy)]
enum FileOrigin {
    // Never used to execute. Admission imports the selected sources before the first node.
    Source,
    RunInput(Uuid),
    Conversation,
    HumanReply,
}

impl Variable {
    fn declaration(&self) -> Value {
        let mut entry = json!({"name":self.name,"type":self.kind.code(),"nullable":self.nullable});
        if let Some(label) = &self._label {
            entry["label"] = json!(label);
        }
        if let Some(description) = &self._description {
            entry["description"] = json!(description);
        }
        if let Some(mime) = &self.mime_type {
            entry["mime_type"] = json!(mime);
        }
        if let Some(format) = &self.document_format {
            entry["document_format"] = json!(format);
        }
        entry
    }

    fn accepts(&self, value: &Value) -> bool {
        value.as_object().is_some_and(|fields| {
            fields.len() == 2
                && fields.get("type").and_then(Value::as_str) == Some(self.kind.code())
                && fields.get("value").is_some_and(|raw| {
                    if raw.is_null() {
                        self.nullable
                    } else if matches!(self.kind, Kind::File | Kind::Document) {
                        match &self.file_origin {
                            Some(FileOrigin::RunInput(run)) => raw.as_str().is_some_and(|uri| {
                                !uri.trim().is_empty()
                                    && !uri.contains('\0')
                                    && (!uri.starts_with("galaris://processes/runs/")
                                        || owned_attachment(*run, raw))
                            }),
                            // The reply service binds the URI to the actual upload
                            // before committing the receipt. This is a type check.
                            Some(
                                FileOrigin::HumanReply
                                | FileOrigin::Conversation
                                | FileOrigin::Source,
                            ) => raw
                                .as_str()
                                .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0')),
                            None => false,
                        }
                    } else {
                        self.kind.accepts(raw)
                    }
                })
        })
    }
}

fn owned_attachment(run: Uuid, value: &Value) -> bool {
    let prefix = format!("galaris://processes/runs/{run}/attachments/");
    value
        .as_str()
        .and_then(|uri| uri.strip_prefix(&prefix))
        .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|file| file.to_string() == id))
}

pub(super) fn resource_list(inputs: &Map<String, Value>) -> Vec<Value> {
    inputs
        .iter()
        .filter_map(|(name, item)| {
            if !matches!(item["type"].as_str(), Some("File" | "Document")) {
                return None;
            }
            Some(json!({"uri":item["value"].as_str()?,"slot":name}))
        })
        .collect()
}

/// Resource values need a separate admission check under both principals.
pub(super) fn scalar_reply(declaration: &Value, value: &Value, typed: bool) -> Option<Value> {
    let variable: Variable = serde_json::from_value(declaration.clone()).ok()?;
    if matches!(variable.kind, Kind::File | Kind::Document)
        || variable.mime_type.is_some()
        || variable.document_format.is_some()
    {
        return None;
    }
    let output = if typed {
        value.clone()
    } else {
        data::pack(variable.kind, value)?
    };
    variable.accepts(&output).then_some(output)
}

pub(super) fn human_reply(declaration: &Value, value: &Value, typed: bool) -> Option<Value> {
    if !matches!(declaration["type"].as_str(), Some("File" | "Document")) {
        return scalar_reply(declaration, value, typed);
    }
    let mut variable: Variable = serde_json::from_value(declaration.clone()).ok()?;
    variable.file_origin = Some(FileOrigin::HumanReply);
    let output = if typed {
        value.clone()
    } else {
        json!({"type":declaration["type"],"value":value})
    };
    variable.accepts(&output).then_some(output)
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum NodeKind {
    #[serde(skip)]
    Passive,
    Start,
    Rest,
    EventWait,
    Timer,
    Task,
    HumanTask,
    If,
    Code,
    Python,
    For,
    While,
    Foreach,
    #[serde(skip)]
    BodyStart,
    #[serde(skip)]
    BodyEnd,
    End,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    kind: NodeKind,
    body: Option<Graph>,
    multi_instance: Option<Value>,
    standard_loop: Option<Value>,
    config: BTreeMap<String, Value>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(rename = "title")]
    title: String,
    #[serde(rename = "x")]
    _x: f64,
    #[serde(rename = "y")]
    _y: f64,
}

impl Node {
    fn calculation(&self) -> bool {
        self.kind == NodeKind::Code
            || self.kind == NodeKind::If && self.config.get("mode").is_some_and(|v| v == "code")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Flow {
    id: String,
    source: String,
    target: String,
    condition: Option<String>,
    loop_return: LoopEdge,
    foreach_branch: Option<String>,
    #[serde(skip)]
    iteration_return: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Actor {
    id: String,
    kind: String,
    user_id: Option<i32>,
    #[serde(rename = "agent_id")]
    _agent_id: Option<i32>,
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "color")]
    _color: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Graph {
    schema_version: String,
    token_semantics: String,
    execution_agent_id: Option<i64>,
    #[serde(default)]
    variables: Vec<Variable>,
    #[serde(default)]
    actors: Vec<Actor>,
    nodes: Vec<Node>,
    flows: Vec<Flow>,
}

/// Only interactive admissions supply a verified human. A manager-relative
/// activity also requires the live launcher ownership check at dispatch.
#[derive(Clone, Copy, Default)]
struct Bindings {
    launcher: Option<i32>,
    requester: Option<i32>,
    conversation: bool,
}

pub(crate) struct Plan {
    variables: BTreeMap<String, Variable>,
    nodes: BTreeMap<String, Node>,
    exits: BTreeMap<String, Vec<Flow>>,
    human_assignees: BTreeMap<String, i32>,
    llm_decisions: BTreeSet<String>,
    agent_tasks: BTreeMap<String, Option<i32>>,
    service_actors: BTreeMap<String, Option<i32>>,
    iterations: BTreeMap<String, iteration::Iteration>,
    pub(crate) start: String,
    pub(crate) uses_python: bool,
}

pub(crate) enum Transition<'a> {
    Follow {
        target: &'a str,
        flow: &'a str,
        decision: Option<bool>,
    },
    Python,
    HumanDecision,
    ModelDecision,
    Finish {
        values: Map<String, Value>,
        names: &'a [String],
    },
}

pub(crate) struct HumanDecision<'a> {
    pub(crate) binary: bool,
    pub(crate) assigned_user_id: i32,
    pub(crate) title: &'a str,
    pub(crate) prompt: &'a str,
    pub(crate) inputs: Map<String, Value>,
}

pub(super) struct ModelPrompt {
    pub selector: crate::app::llm::process::Selector,
    pub prompt: String,
    pub inputs: Value,
    pub task: bool,
}

pub(super) fn valid_cases<'a>(
    ports: &Value,
    flows: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> bool {
    let Some(ports) = ports.as_array() else { return false };
    let ids: BTreeSet<_> = ports.iter().filter_map(Value::as_str).collect();
    if ids.len() != ports.len() || ids.iter().any(|id| id.is_empty()) {
        return false;
    }
    let mut cases = 0usize;
    let mut defaults = 0usize;
    for (id, description) in flows {
        match description {
            Some(text) if ids.contains(id) && !text.trim().is_empty() && !text.contains('\0') => cases += 1,
            None if !ids.contains(id) => defaults += 1,
            _ => return false,
        }
    }
    defaults == 1 && cases > 0
}

#[test]
fn decisions_accept_more_than_a_byte_of_alternatives() {
    let ports: Vec<_> = (0..512).map(|i| format!("option_{i}")).collect();
    let cases = ports.iter().map(|s| (s.as_str(), Some("Valid condition")));
    assert!(!valid_cases(&json!(ports), cases.clone()));
    assert!(valid_cases(
        &json!(ports),
        cases.chain([("fallback", None)])
    ));
}

pub(super) fn model_condition(config: &BTreeMap<String, Value>, task: bool) -> bool {
    (if task {
        !config.contains_key("mode")
    } else {
        config.get("mode").and_then(Value::as_str) == Some("ai")
    }) && config.get("ai_mode").and_then(Value::as_str) == Some("llm")
        && config.keys().all(|k| {
            matches!(
                k.as_str(),
                "prompt" | "mode" | "ai_mode" | "llm_id" | "llm_profile"
            ) || !task && k == "case_when" && config.contains_key("llm_profile")
                || k == "prompt_media_type" && config[k] == "text/html"
                || task && k == "actor" && config[k].is_string()
        })
        && crate::app::llm::process::Selector::parse(
            config.get("llm_id"),
            config.get("llm_profile"),
            task,
        )
        .is_some()
        && config
            .get("prompt")
            .and_then(Value::as_str)
            .is_some_and(|prompt| {
                !prompt.trim().is_empty()
                    && !prompt.contains('\0')
            })
}

impl Plan {
    // Closed event profiles have no data bindings or external activities.
    // Their own parser must first verify the complete execution graph.
    fn passive<'a>(start: &str, items: impl Iterator<Item = &'a Value>) -> Option<Self> {
        let mut nodes = BTreeMap::new();
        for item in items {
            let id = item["id"].as_str()?.to_owned();
            let node = Node {
                id: id.clone(),
                kind: NodeKind::Passive,
                body: None,
                multi_instance: None,
                standard_loop: None,
                title: item["title"].as_str()?.to_owned(),
                config: BTreeMap::new(),
                inputs: vec![],
                outputs: vec![],
                _x: 0.0,
                _y: 0.0,
            };
            if nodes.insert(id, node).is_some() {
                return None;
            }
        }
        nodes.contains_key(start).then_some(Self {
            start: start.to_owned(),
            nodes,
            variables: BTreeMap::new(),
            exits: BTreeMap::new(),
            human_assignees: BTreeMap::new(),
            llm_decisions: BTreeSet::new(),
            agent_tasks: BTreeMap::new(),
            service_actors: BTreeMap::new(),
            iterations: BTreeMap::new(),
            uses_python: false,
        })
    }

    pub(crate) fn is_local(&self) -> bool {
        self.is_scheduled()
            && !self.has_file_inputs()
            && self.llm_decisions.is_empty()
            && !self.has_agent_tasks()
            && self.service_actors.is_empty()
            && !self
                .nodes
                .values()
                .any(|node| node.kind == NodeKind::EventWait)
    }

    pub(super) fn executor(&self, node: &str, launcher: i32) -> i32 {
        self.agent_tasks
            .get(node)
            .or_else(|| self.service_actors.get(node))
            .copied()
            .flatten()
            .unwrap_or(launcher)
    }

    pub(super) fn executors(&self) -> BTreeSet<i32> {
        self.agent_tasks
            .values()
            .chain(self.service_actors.values())
            .flatten()
            .copied()
            .collect()
    }

    pub(super) fn accepts_checkpoint(&self, key: &str, data: &Value) -> bool {
        self.nodes
            .get(key)
            .is_some_and(|node| matches!(node.kind, NodeKind::Rest | NodeKind::Code))
            && data.as_object().is_some_and(|d| {
                d.iter().all(|(name, item)| {
                    self.variables
                        .get(name)
                        .is_some_and(|var| var.accepts(item))
                })
            })
    }

    pub(super) fn work_executors(&self) -> BTreeSet<i32> {
        self.agent_tasks.values().flatten().copied().collect()
    }

    pub(super) fn rest_services(&self, launcher: i32) -> impl Iterator<Item = (&str, i32, &str)> {
        self.nodes
            .values()
            .filter(|n| n.kind == NodeKind::Rest)
            .filter_map(move |n| {
                Some((
                    n.id.as_str(),
                    self.executor(&n.id, launcher),
                    n.config.get("service_code")?.as_str()?,
                ))
            })
    }

    pub(super) fn rest_continuation(&self, key: &str) -> Option<Transition<'_>> {
        (self.nodes.get(key)?.kind == NodeKind::Rest).then(|| self.unconditional(key))?
    }


    pub(super) fn participants(&self, launcher: i32) -> BTreeSet<i32> {
        let mut agents = self.executors();
        agents.insert(launcher);
        agents
    }

    pub(crate) fn has_agent_tasks(&self) -> bool {
        !self.agent_tasks.is_empty()
    }
    fn managed_tasks(&self) -> bool {
        self.is_scheduled() && self.llm_decisions.is_empty() && self.has_agent_tasks()
    }

    pub(super) fn is_scheduled(&self) -> bool {
        !self.uses_python && self.is_interactive() && self.human_assignees.is_empty()
    }

    pub(super) fn is_interactive(&self) -> bool {
        // Every supported activity has a runtime path. An isolated
        // program must also fit the supervisor's handle table.
        !self.uses_python
            || self
                .nodes
                .values()
                .filter(|n| n.kind == NodeKind::Python)
                .all(|n| {
                    self.python_capabilities(&n.id)
                        .is_some_and(|entries| entries.len() <= 16)
                })
    }

    #[cfg(test)]
    pub(crate) fn compile(xml: &str) -> Option<(Self, Value)> {
        let graph = super::bpmn_linear_compiler::compile_for_execution(xml)?;
        Some((Self::from_frozen(&graph)?, graph))
    }

    pub(crate) fn from_frozen(graph: &Value) -> Option<Self> {
        Self::from_graph(graph, None, false, Bindings::default())
    }

    /// Direct launches may alternate managed tasks and REST on a single path.
    pub(super) fn mixed(graph: &Value) -> Option<Self> {
        let path = super::scheduled_run_router::retry::linear_path(graph)?;
        let [_, activities @ .., _] = path.as_slice() else { return None };
        if !activities.iter().any(|node| node["kind"] == "rest")
            || !activities.iter().any(|node| node["kind"] == "task")
            || activities.iter().any(|node| node["kind"] != "task" && node["kind"] != "rest")
        {
            return None;
        }
        Self::from_graph(graph, None, true, Bindings::default()).filter(Self::managed_tasks)
    }

    pub(super) fn running(graph: &Value, run: Uuid, launcher: i32) -> Option<Self> {
        Self::from_frozen_with_files(graph, run)
            .or_else(|| Self::mixed(graph))
            .or_else(|| Self::launcher_tasks(graph, launcher))
    }

    // Resolve actor aliases after expanding all nested bodies. A different
    // agent cannot lend the launcher an account or work permissions.
    pub(super) fn launcher_tasks(graph: &Value, launcher: i32) -> Option<Self> {
        Self::from_graph(
            graph,
            None,
            false,
            Bindings {
                launcher: Some(launcher),
                ..Bindings::default()
            },
        )
        .filter(Self::is_interactive)
    }

    pub(super) fn for_requester(graph: &Value, launcher: i32, user: i32) -> Option<Self> {
        Self::from_graph(
            graph,
            Some(FileOrigin::Source),
            false,
            Bindings {
                launcher: Some(launcher),
                requester: Some(user),
                conversation: false,
            },
        )
        .filter(Self::is_interactive)
    }

    pub(super) fn for_conversation(graph: &Value, launcher: i32, user: i32) -> Option<Self> {
        Self::from_graph(
            graph,
            Some(FileOrigin::Conversation),
            false,
            Bindings {
                launcher: Some(launcher),
                requester: Some(user),
                conversation: true,
            },
        )
        .filter(Self::is_interactive)
    }

    pub(super) fn in_run(snapshot: &Value, run: Uuid, launcher: i32) -> Option<Self> {
        let graph = snapshot.pointer("/definition/graph")?;
        if super::native_launch::with_dossier(snapshot) {
            let user = i32::try_from(snapshot["native_participant"].as_i64()?).ok()?;
            Self::for_conversation(graph, launcher, user)
        } else if (snapshot["http_dispatch_runtime"] == "rust"
            || super::native_launch::delegated(snapshot))
            && snapshot["native_work_requester"].is_i64()
        {
            let user = i32::try_from(snapshot["native_work_requester"].as_i64()?).ok()?;
            Self::for_run_inputs(graph, run, launcher, user)
        } else {
            Self::running(graph, run, launcher)
        }
    }

    pub(super) fn for_run_inputs(
        graph: &Value,
        run: Uuid,
        launcher: i32,
        user: i32,
    ) -> Option<Self> {
        Self::from_graph(
            graph,
            Some(FileOrigin::RunInput(run)),
            false,
            Bindings {
                launcher: Some(launcher),
                requester: Some(user),
                conversation: false,
            },
        )
        .or_else(|| Self::mixed(graph))
    }

    /// Only reserved runs can bind launch attachments. A later human
    /// reply is authorized separately by its owning conversation.
    #[cfg(test)]
    pub(super) fn compile_with_files(xml: &str, run: Uuid) -> Option<(Self, Value)> {
        let graph = super::bpmn_linear_compiler::compile_for_execution(xml)?;
        Some((Self::from_frozen_with_files(&graph, run)?, graph))
    }

    pub(super) fn from_frozen_with_files(graph: &Value, run: Uuid) -> Option<Self> {
        Self::from_graph(
            graph,
            Some(FileOrigin::RunInput(run)),
            false,
            Bindings::default(),
        )
    }

    pub(super) fn has_file_inputs(&self) -> bool {
        self.variables.values().any(|v| {
            matches!(
                v.file_origin,
                Some(FileOrigin::RunInput(_) | FileOrigin::Conversation | FileOrigin::Source)
            )
        })
    }

    pub(super) fn files_unchanged(&self, input: &Value, data: &Value) -> bool {
        self.variables
            .values()
            .filter(|v| {
                matches!(
                    v.file_origin,
                    Some(FileOrigin::RunInput(_) | FileOrigin::Conversation | FileOrigin::Source)
                )
            })
            .all(|variable| {
                input.get(&variable.name).is_some_and(|value| {
                    variable.accepts(value) && data.get(&variable.name) == Some(value)
                })
            })
    }

    fn from_graph(
        graph: &Value,
        files: Option<FileOrigin>,
        mixed: bool,
        bindings: Bindings,
    ) -> Option<Self> {
        if !mixed && let Some(schedule) = super::bpmn_linear_compiler::timer_cycle::parse(graph) {
            super::bpmn_linear_compiler::timer_cycle::write("preview", graph, None)?;
            return Self::passive(&schedule.start, graph["nodes"].as_array()?.iter());
        }
        if !mixed && graph["nodes"][1]["multi_instance"]["notification"]["behavior"] == "Complex" {
            super::bpmn_linear_compiler::complex_error::write("preview", graph, None)?;
            let nodes = graph["nodes"].as_array()?;
            let body = nodes[1]["body"]["nodes"].as_array()?;
            return Self::passive(nodes[0]["id"].as_str()?, nodes.iter().chain(body));
        }
        if let Some(variables) = graph["variables"].as_array()
            && variables
                .iter()
                .any(|v| v["type"] == "File" || v["type"] == "Document")
            && !super::bpmn_linear_compiler::call_profile::declarations(variables)
        {
            return None;
        }
        let mut graph: Graph = serde_json::from_value(graph.clone()).ok()?;
        // A v1 graph saved by the editor defaults to Galaris semantics.
        // Its untyped start/end edge has the same deterministic meaning as
        // the standard XML equivalent. Human tasks may return untyped text.
        let legacy = graph.schema_version == "galaris.bpmn/v1";
        if !(graph.schema_version == "galaris.bpmn/v2"
            && matches!(graph.token_semantics.as_str(), "galaris" | "bpmn")
            || legacy
                && matches!(graph.token_semantics.as_str(), "galaris" | "bpmn")
                && graph.variables.is_empty())
            || graph.nodes.len() < 2
        {
            return None;
        }
        let fallback = graph
            .execution_agent_id
            .map(i32::try_from)
            .transpose()
            .ok()?;
        if fallback.is_some_and(|id| id <= 0) {
            return None;
        }
        let iterations = iteration::expand(&mut graph)?;
        let mut variables = BTreeMap::new();
        for variable in graph.variables {
            if variable.kind != Kind::File && variable.mime_type.is_some()
                || variable.kind != Kind::Document && variable.document_format.is_some()
            {
                return None;
            }
            if variables.insert(variable.name.clone(), variable).is_some() {
                return None;
            }
        }
        let mut actors = BTreeMap::new();
        for actor in graph.actors {
            if matches!(
                actor.id.as_str(),
                "_agent_manager" | "_conversation_participant" | "_launching_agent"
            ) || actors.insert(actor.id.clone(), actor).is_some()
            {
                return None;
            }
        }
        let mut human_assignees = BTreeMap::new();
        let mut llm_decisions = BTreeSet::new();
        let mut agent_tasks = BTreeMap::new();
        let mut service_actors = BTreeMap::new();
        let mut start = None;
        let mut uses_python = false;
        let mut nodes = BTreeMap::new();
        for mut node in graph.nodes {
            if (node.multi_instance.is_some() || node.standard_loop.is_some())
                && node.kind != NodeKind::Rest
                || node.multi_instance.is_some() && node.standard_loop.is_some()
                || node.kind == NodeKind::Rest && !mixed && bindings.requester.is_none()
            {
                return None;
            }
            let model = matches!(node.kind, NodeKind::If | NodeKind::Task)
                && model_condition(&node.config, node.kind == NodeKind::Task);
            let cases = node.kind == NodeKind::If && xpath_cases(&node.config);
            // Both editor generations encode the same explicit activity
            // contracts. Only a bare imported condition has different semantics.
            if legacy
                && !matches!(
                    node.kind,
                    NodeKind::Start | NodeKind::End | NodeKind::HumanTask
                )
            {
                return None;
            }
            let binary = node.kind == NodeKind::If
                && node.config.get("mode").and_then(Value::as_str) == Some("human");
            let human = binary || node.kind == NodeKind::HumanTask;
            let assigned = node.kind == NodeKind::Task && !model;
            if (assigned || model || human)
                && node
                    .config
                    .get("prompt_media_type")
                    .is_some_and(|v| v == "text/html")
                && !node.config.contains_key("human_prompt_variable")
            {
                let text =
                    crate::core::editorial::instruction_text(node.config.get("prompt")?.as_str()?)?;
                node.config.insert("prompt".into(), Value::String(text));
            }
            if assigned
                || node.kind == NodeKind::Rest
                || node.kind == NodeKind::Python
                || node.calculation()
            {
                let executor = match node.config.get("actor").and_then(Value::as_str) {
                    Some("_launching_agent") => bindings.launcher,
                    Some(role) => {
                        let actor = actors.get(role)?;
                        if actor.kind != "agent" || actor.user_id.is_some() {
                            return None;
                        }
                        Some(actor._agent_id.or(fallback).or(bindings.launcher)?)
                    }
                    None => fallback.or(bindings.launcher),
                };
                if executor.is_some_and(|id| id <= 0)
                    || (executor != bindings.launcher && bindings.requester.is_none())
                    || assigned && !node.config.get("prompt")
                        .and_then(Value::as_str)
                        .is_some_and(|p| {
                            !p.trim().is_empty() && !p.contains('\0')
                        })
                {
                    return None;
                }
                if assigned {
                    agent_tasks.insert(node.id.clone(), executor);
                } else {
                    service_actors.insert(node.id.clone(), executor);
                }
            }
            if !matches!(
                node.kind,
                NodeKind::Start
                    | NodeKind::BodyStart
                    | NodeKind::For
                    | NodeKind::While
                    | NodeKind::If
                    | NodeKind::Python
                    | NodeKind::EventWait
                    | NodeKind::Timer
                    | NodeKind::Rest
            ) && !node.calculation()
                && !human
                && !model
                && !cases
                && !assigned
                && !node.inputs.is_empty()
                || !matches!(
                    node.kind,
                    NodeKind::End
                        | NodeKind::BodyEnd
                        | NodeKind::For
                        | NodeKind::While
                        | NodeKind::Python
                        | NodeKind::Code
                        | NodeKind::Task
                        | NodeKind::HumanTask
                        | NodeKind::Rest
                ) && !node.outputs.is_empty()
                || node
                    .inputs
                    .iter()
                    .chain(&node.outputs)
                    .any(|name| !variables.contains_key(name))
            {
                return None;
            }
            if model {
                // A model's lane is presentation only. The profile is resolved
                // under the launcher's own permissions, never the lane actor's.
                if let Some(role) = node.config.get("actor") {
                    let role = role.as_str()?;
                    if !matches!(
                        role,
                        "_agent_manager" | "_conversation_participant" | "_launching_agent"
                    ) && !actors.contains_key(role)
                    {
                        return None;
                    }
                }
                llm_decisions.insert(node.id.clone());
            } else if human {
                if (!binary && node.config.contains_key("mode"))
                    || node.config.keys().any(|key| {
                        !(key == "prompt_media_type" && node.config[key] == "text/html")
                            && !matches!(
                                key.as_str(),
                                "mode" | "actor" | "prompt" | "human_prompt_variable"
                            )
                    })
                {
                    return None;
                }
                let assigned = match node.config.get("actor")?.as_str()? {
                    "_agent_manager" => bindings.requester,
                    "_conversation_participant" if bindings.conversation => bindings.requester,
                    role => {
                        let actor = actors.get(role)?;
                        if actor.kind != "human" || actor._agent_id.is_some() {
                            return None;
                        }
                        actor.user_id.or(if bindings.conversation {
                            bindings.requester
                        } else {
                            None
                        })
                    }
                }
                .filter(|id| *id > 0)?;
                if let Some(value) = node.config.get("human_prompt_variable") {
                    let name = value.as_str()?;
                    if !node.inputs.iter().any(|input| input == name)
                        || variables.get(name)?.kind != Kind::String
                    {
                        return None;
                    }
                } else {
                    let prompt = node.config.get("prompt")?.as_str()?;
                    if prompt.trim().is_empty()
                        || prompt.contains('\0')
                    {
                        return None;
                    }
                }
                human_assignees.insert(node.id.clone(), assigned);
            } else if node.kind == NodeKind::EventWait && node.config.contains_key("signal_ref")
                || node.kind == NodeKind::End && node.config.contains_key("emit_signal")
            {
                if !node.inputs.is_empty() || !node.outputs.is_empty()
                    || node.config.keys().any(|k| !matches!(k.as_str(), "signal_ref" | "emit_signal" | "interrupt")) {
                    return None;
                }
            } else if node.kind == NodeKind::EventWait {
                let (_, variable) =
                    super::bpmn_linear_compiler::named_wait(&node.config, &node.inputs)?;
                if variables.get(variable)?.kind != Kind::String {
                    return None;
                }
            } else if node.kind == NodeKind::Timer {
                super::bpmn_linear_compiler::timers::expression(&json!(node.config))?;
                if !node.outputs.is_empty() {
                    return None;
                }
                if let Some(name) = node.config.get("date_variable") {
                    let name = name.as_str()?;
                    if !node.inputs.iter().any(|key| key == name)
                        || variables.get(name)?.kind != Kind::Datetime
                    {
                        return None;
                    }
                }
            } else if node.kind == NodeKind::Rest {
                let config = json!(node.config);
                if !super::rest_activities::valid_config(&config, &node.outputs) {
                    return None;
                }
                if ["preprocess", "postprocess"]
                    .iter()
                    .any(|key| config[*key].as_str().is_some_and(|s| !s.trim().is_empty()))
                {
                    uses_python = true;
                }
            } else if node.calculation() {
                if !super::bpmn_linear_compiler::calculation_config(
                    &node.config,
                    node.kind == NodeKind::If,
                ) {
                    return None;
                }
                uses_python = true;
            } else if node.kind == NodeKind::Python {
                if !super::bpmn_linear_compiler::direct_python_config(
                        node.config.keys().map(String::as_str),
                        |key| node.config.get(key),
                    )
                {
                    return None;
                }
                uses_python = true;
            } else if !assigned
                && !cases
                && !node.iterates()
                && node.kind != NodeKind::Rest
                && !(node.config.is_empty()
                    || matches!(
                        node.kind,
                        NodeKind::Start | NodeKind::End | NodeKind::BodyStart | NodeKind::BodyEnd
                    ) && node.config.len() == 1
                        && node.config.get("actor").and_then(Value::as_str)
                            == Some("_launching_agent"))
            {
                return None;
            }
            if node.kind == NodeKind::Start && start.replace(node.id.clone()).is_some() {
                return None;
            }
            if nodes.insert(node.id.clone(), node).is_some() {
                return None;
            }
        }
        let start = start?;
        let mut exits = BTreeMap::<String, Vec<Flow>>::new();
        let mut ingresses = BTreeMap::<String, usize>::new();
        let mut flow_ids = BTreeSet::new();
        for flow in graph.flows {
            if matches!(flow.loop_return, LoopEdge::Plain(true))
                || !nodes.contains_key(&flow.target)
                || !nodes.contains_key(&flow.source)
                || !flow_ids.insert(flow.id.clone())
            {
                return None;
            }
            if !flow.iteration_return && matches!(flow.loop_return, LoopEdge::Plain(false)) {
                *ingresses.entry(flow.target.clone()).or_default() += 1;
            }
            exits.entry(flow.source.clone()).or_default().push(flow);
        }
        for (key, node) in &nodes {
            let outgoing = exits.get(key).map_or(&[] as &[Flow], Vec::as_slice);
            let incoming = ingresses.get(key).copied().unwrap_or_default();
            for edge in outgoing {
                if matches!(edge.loop_return, LoopEdge::Return(_)) {
                    let test = nodes.get(&edge.target)?;
                    if node.kind != NodeKind::Code || test.kind != NodeKind::If || !test.calculation()
                        || !exits.get(&edge.target)?.iter().any(|arm| arm.target == node.id
                            && arm.condition.as_deref() == Some("decision"))
                    {
                        return None;
                    }
                }
            }
            match (node.kind, incoming, outgoing) {
                (NodeKind::Start, 0, [flow]) if flow.condition.is_none() => (),
                (
                    NodeKind::Python
                    | NodeKind::Code
                    | NodeKind::Task
                    | NodeKind::HumanTask
                    | NodeKind::EventWait
                    | NodeKind::Timer
                    | NodeKind::Rest,
                    1..,
                    [flow],
                ) if flow.condition.is_none() => (),
                (NodeKind::End, 1.., []) => (),
                (NodeKind::BodyStart | NodeKind::BodyEnd, 1.., [edge])
                    if edge.condition.is_none() =>
                {
                    ()
                }
                (NodeKind::For | NodeKind::Foreach | NodeKind::While, 1.., [_, _]) => (),
                (NodeKind::If, 1.., flows) if node.config.contains_key("case_when") => {
                    if !(llm_decisions.contains(key)
                        || xpath_cases(&node.config)
                            && flows
                                .iter()
                                .filter_map(|f| f.condition.as_deref())
                                .all(|text| condition::valid_case(text, &node.inputs)))
                        || !valid_cases(
                            &node.config["case_when"],
                            flows
                                .iter()
                                .map(|f| (f.id.as_str(), f.condition.as_deref())),
                        )
                    {
                        return None;
                    }
                }
                (NodeKind::If, 1.., flows) if flows.len() >= 2 => {
                    if flows.iter().filter(|flow| flow.condition.is_none()).count() != 1 {
                        return None;
                    }
                    if human_assignees.contains_key(key) || llm_decisions.contains(key) || node.calculation() {
                        // This boolean is the recorded decision, not a workflow variable.
                        if flows.len() != 2
                            || !flows
                                .iter()
                                .any(|flow| flow.condition.as_deref() == Some("decision"))
                        {
                            return None;
                        }
                    } else {
                        let selected = if node.inputs.is_empty() {
                            variables.keys().cloned().collect::<Vec<_>>()
                        } else {
                            node.inputs.clone()
                        };
                        for text in flows.iter().filter_map(|flow| flow.condition.as_deref()) {
                            if !condition::valid_case(text, &selected) {
                                return None;
                            }
                        }
                    }
                }
                _ => return None,
            }
        }
        // Only exclusive decisions can branch in this plan. A shared
        // continuation is safe. Count every incoming forward edge to reject
        // cycles without confusing a merge with a second execution.
        let mut reached = 0;
        let mut visit = VecDeque::from([start.as_str()]);
        while let Some(node) = visit.pop_front() {
            reached += 1;
            for flow in exits.get(node).into_iter().flatten() {
                if !flow.iteration_return && matches!(flow.loop_return, LoopEdge::Plain(false)) {
                    let remaining = ingresses.get_mut(&flow.target)?;
                    *remaining = remaining.checked_sub(1)?;
                    if *remaining == 0 {
                        visit.push_back(flow.target.as_str());
                    }
                }
            }
        }
        if reached != nodes.len() {
            return None;
        }
        for variable in variables.values_mut() {
            if matches!(variable.kind, Kind::File | Kind::Document) {
                let name = &variable.name;
                let input = nodes[&start].inputs.contains(name) || variable.default.is_some();
                // Data may be produced, consumed and replaced like a scalar.
                // Only an admitted input or the receipt of the actual writer
                // can make its reference usable, never the declaration alone.
                variable.file_origin = Some(if input {
                    files?
                } else {
                    FileOrigin::HumanReply
                });
                if let Some(value) = &variable.default {
                    // A default is an unbound URI. Admission resolves it with
                    // the same authority as an explicit input before execution.
                    super::mcp::preparation::collection::normalize(
                        &variable.declaration(),
                        value,
                        true,
                    )?;
                }
                continue;
            }
            if variable
                .default
                .as_ref()
                .is_some_and(|value| !variable.accepts(value))
            {
                return None;
            }
        }
        Some(Self {
            variables,
            nodes,
            exits,
            human_assignees,
            llm_decisions,
            agent_tasks,
            service_actors,
            iterations,
            start,
            uses_python,
        })
    }

    pub(super) fn launch_input(
        &self,
        mut supplied: Map<String, Value>,
        typed: bool,
    ) -> Result<Map<String, Value>, &'static str> {
        if !typed {
            for (name, value) in &mut supplied {
                let variable = self.variables.get(name).ok_or("Unknown input")?;
                *value = data::pack(variable.kind, value).ok_or("Invalid Process input")?;
            }
        }
        self.input(&supplied)
    }

    pub(super) fn uses_default(&self, name: &str, value: &Value) -> bool {
        self.variables.get(name).and_then(|v| v.default.as_ref()) == Some(value)
    }

    pub(crate) fn input(
        &self,
        supplied: &Map<String, Value>,
    ) -> Result<Map<String, Value>, &'static str> {
        let selected = &self.nodes[&self.start].inputs;
        if supplied.keys().any(|name| !selected.contains(name)) {
            return Err("Process input contains an undeclared variable");
        }
        let mut data = Map::new();
        for (name, variable) in &self.variables {
            if let Some(value) = supplied.get(name).or(variable.default.as_ref()) {
                if !variable.accepts(value) {
                    return Err("Process input has an invalid typed value");
                }
                data.insert(name.clone(), value.clone());
            } else if selected.contains(name) {
                return Err("Process input is missing a selected variable");
            }
        }
        Ok(data)
    }

    pub(crate) fn selected_inputs(&self) -> impl Iterator<Item = &String> {
        self.nodes[&self.start].inputs.iter()
    }

    pub(crate) fn human_assignees(&self) -> impl Iterator<Item = i32> + '_ {
        self.human_assignees.values().copied()
    }

    pub(crate) fn human_assignee(&self, node: &str) -> Option<i32> {
        self.human_assignees.get(node).copied()
    }

    pub(crate) fn human_decision<'a>(
        &'a self,
        key: &str,
        data: &'a Value,
    ) -> Option<HumanDecision<'a>> {
        let assigned_user_id = self.human_assignee(key)?;
        let node = self.nodes.get(key)?;
        let mut inputs = Map::new();
        for name in &node.inputs {
            if let Some(value) = data.get(name) {
                if !self.variables.get(name)?.accepts(value) {
                    return None;
                }
                inputs.insert(name.clone(), value.clone());
            }
        }
        let prompt = match node.config.get("human_prompt_variable") {
            Some(name) => data.get(name.as_str()?)?.get("value")?.as_str()?,
            None => node.config.get("prompt")?.as_str()?,
        };
        if prompt.trim().is_empty() || prompt.contains('\0') {
            return None;
        }
        let title = if node.title.is_empty() {
            node.id.as_str()
        } else {
            node.title.as_str()
        };
        Some(HumanDecision {
            binary: node.kind == NodeKind::If,
            assigned_user_id,
            title,
            prompt,
            inputs,
        })
    }

    pub(crate) fn human_continuation(&self, node: &str, decision: bool) -> Option<Transition<'_>> {
        self.human_assignee(node)?;
        if self.nodes.get(node)?.kind == NodeKind::HumanTask {
            self.unconditional(node)
        } else {
            self.branch(node, decision)
        }
    }

    pub(super) fn agent_task(&self, node: &str, data: &Value) -> Option<(String, String, Value)> {
        if !self.agent_tasks.contains_key(node) {
            return None;
        }
        let current = self.nodes.get(node)?;
        let mut selected = Map::new();
        for name in &current.inputs {
            if let Some(value) = data.get(name) {
                if !self.variables.get(name)?.accepts(value) {
                    return None;
                }
                selected.insert(name.clone(), value.clone());
            }
        }
        let outputs = current
            .outputs
            .iter()
            .map(|name| {
                self.variables
                    .get(name)
                    .map(|v| json!({"name":name,"type":v.kind.code(),"nullable":v.nullable}))
            })
            .collect::<Option<Vec<_>>>()?;
        let prompt = format!(
            "{}\n\nSelected input data: {}\nOutput variables: {}\nSubmit the activity result with process_activity_complete using ordinary JSON values. Stop after acceptance.",
            current.config.get("prompt")?.as_str()?,
            json!(selected),
            json!(outputs)
        );
        Some((
            if current.title.trim().is_empty() {
                node.to_owned()
            } else {
                current.title.clone()
            },
            prompt,
            Value::Object(selected),
        ))
    }

    pub(super) fn model_prompt(&self, node: &str, data: &Value) -> Option<ModelPrompt> {
        self.llm_decisions.get(node)?;
        let node = self.nodes.get(node)?;
        let mut selected = Map::new();
        let mut inputs = Vec::new();
        for key in &node.inputs {
            let variable = self.variables.get(key)?;
            let mut field = variable.declaration();
            field["initialized"] = json!(data.get(key).is_some());
            if let Some(value) = data.get(key) {
                if !variable.accepts(value) {
                    return None;
                }
                selected.insert(key.clone(), value.clone());
                field["typed_value"] = value.clone();
            }
            inputs.push(field);
        }
        let task = node.kind == NodeKind::Task;
        let selector = crate::app::llm::process::Selector::parse(
            node.config.get("llm_id"),
            node.config.get("llm_profile"),
            task,
        )?;
        let outputs = node
            .outputs
            .iter()
            .map(|name| self.variables.get(name).map(Variable::declaration))
            .collect::<Option<Vec<_>>>()?;
        let mut contract =
            json!({"input_variables":inputs,"output_variables":outputs,"input_files":resource_list(&selected)});
        let cases = node.config.contains_key("case_when");
        if cases {
            let mut criteria = Map::new();
            for flow in self.exits.get(&node.id)? {
                if let Some(text) = &flow.condition {
                    criteria.insert(format!("case_{}", flow.id), json!(text));
                }
            }
            criteria.insert("otherwise".into(), json!("None of the listed cases applies."));
            contract["control_result"] = json!({"name":"decision","type":"choice","criteria":criteria});
        } else if !task {
            contract["control_result"] = json!({"name":"decision","type":"bool"});
        }
        let prompt = format!(
            "{}\n\nProcess activity contract (JSON):\n{contract}",
            node.config["prompt"].as_str()?
        );
        Some(ModelPrompt {
            selector,
            prompt,
            inputs: Value::Object(selected),
            task,
        })
    }

    pub(super) fn model_outputs(&self, key:&str, result:&Value, data:&Value) -> Option<Map<String,Value>> {
        self.outputs(key,result,data,false)
    }

    pub(super) fn activity_outputs(&self, key:&str, result:&Value, data:&Value) -> Option<Map<String,Value>> {
        self.outputs(key,result,data,true)
    }

    fn outputs(
        &self,
        key: &str,
        result: &Value,
        data: &Value,
        typed: bool,
    ) -> Option<Map<String, Value>> {
        let node = self.nodes.get(key)?;
        if !matches!(node.kind, NodeKind::Task | NodeKind::HumanTask) {
            return None;
        }
        let mut outputs = Map::new();
        data.as_object()?;
        for (name, raw) in result.as_object()? {
            if !node.outputs.contains(name) {
                return None;
            }
            let variable = self.variables.get(name)?;
            let value = if typed {
                raw.clone()
            } else {
                data::pack(variable.kind, raw)?
            };
            if !variable.accepts(&value) {
                return None;
            }
            outputs.insert(name.clone(), value);
        }
        Some(outputs)
    }

    pub(super) fn model_continuation(&self, node: &str, decision: &Value) -> Option<Transition<'_>> {
        self.llm_decisions.get(node)?;
        if self.nodes.get(node)?.kind != NodeKind::If {
            return None;
        }
        if self.nodes.get(node)?.config.contains_key("case_when") {
            let choice = decision.as_str()?;
            let flow = self.exits.get(node)?.iter().find(|f| match &f.condition {
                Some(_) => choice.strip_prefix("case_") == Some(f.id.as_str()),
                None => choice == "otherwise",
            })?;
            return Some(Transition::Follow { target: &flow.target, flow: &flow.id, decision: None });
        }
        self.branch(node, decision.as_bool()?)
    }

    pub(super) fn signal_transition(&self, key: &str) -> Option<Transition<'_>> {
        let node = self.nodes.get(key)?;
        (node.kind == NodeKind::EventWait && node.config.contains_key("signal_ref"))
            .then(|| self.unconditional(key))?
    }

    pub(super) fn named_wait(&self, key: &str) -> Option<(&str, &str, Transition<'_>)> {
        let node = self.nodes.get(key)?;
        if node.kind != NodeKind::EventWait {
            return None;
        }
        let (name, variable) = super::bpmn_linear_compiler::named_wait(&node.config, &node.inputs)?;
        Some((name, variable, self.unconditional(key)?))
    }

    pub(super) fn timer(&self, key: &str) -> Option<(&BTreeMap<String, Value>, Transition<'_>)> {
        let node = self
            .nodes
            .get(key)
            .filter(|node| node.kind == NodeKind::Timer)?;
        Some((&node.config, self.unconditional(key)?))
    }

    pub(super) fn task_continuation(&self, node: &str) -> Option<Transition<'_>> {
        if self.nodes.get(node)?.kind != NodeKind::Task {
            return None;
        }
        self.unconditional(node)
    }

    fn unconditional(&self, node: &str) -> Option<Transition<'_>> {
        let flow = self.exits.get(node)?.first()?;
        Some(Transition::Follow {
            target: &flow.target,
            flow: &flow.id,
            decision: None,
        })
    }

    fn branch(&self, node: &str, decision: bool) -> Option<Transition<'_>> {
        let flow = self
            .exits
            .get(node)?
            .iter()
            .find(|flow| flow.condition.is_some() == decision)?;
        Some(Transition::Follow {
            target: &flow.target,
            flow: &flow.id,
            decision: Some(decision),
        })
    }

    pub(super) fn return_pause(&self, node: &str) -> Option<&LoopPause> {
        let [outgoing] = self.exits.get(node)?.as_slice() else { return None };
        match &outgoing.loop_return {
            LoopEdge::Return(pause) => Some(pause),
            LoopEdge::Plain(_) => None,
        }
    }

    pub(crate) fn transition(&self, node: &str, data: &Value) -> Option<Transition<'_>> {
        let node = self.nodes.get(node)?;
        match node.kind {
            NodeKind::For | NodeKind::While | NodeKind::Foreach => None,
            NodeKind::Start | NodeKind::BodyStart | NodeKind::BodyEnd => {
                let flow = self.exits.get(&node.id)?.first()?;
                Some(Transition::Follow {
                    target: &flow.target,
                    flow: &flow.id,
                    decision: None,
                })
            }
            NodeKind::If if node.calculation() => Some(Transition::Python),
            NodeKind::If => {
                if self.llm_decisions.contains(&node.id) {
                    return Some(Transition::ModelDecision);
                }
                if self.human_assignee(&node.id).is_some() {
                    return Some(Transition::HumanDecision);
                }
                let flows = self.exits.get(&node.id)?;
                if xpath_cases(&node.config) {
                    let mut selected = flows.iter().find(|flow| flow.condition.is_none())?;
                    for port in node.config["case_when"].as_array()? {
                        let Some(flow) = flows.iter().find(|f| *port == f.id) else {
                            continue;
                        };
                        let text = flow.condition.as_deref()?;
                        let matches = xpath_boolean(text).or_else(|| {
                            condition::Condition::parse(text, &node.inputs, false)?.decide(data, 0)
                        })?;
                        if matches {
                            selected = flow;
                            break;
                        }
                    }
                    return Some(Transition::Follow {
                        target: &selected.target,
                        flow: &selected.id,
                        decision: None,
                    });
                }
                let fields = if node.inputs.is_empty() {
                    self.variables.keys().cloned().collect::<Vec<_>>()
                } else {
                    node.inputs.clone()
                };
                let mut selected = flows.iter().find(|f| f.condition.is_none())?;
                for flow in flows {
                    if let Some(text) = flow.condition.as_deref()
                        && xpath_boolean(text).or_else(|| {
                            condition::Condition::parse(text, &fields, false)?.decide(data, 0)
                        })?
                    {
                        selected = flow;
                        break;
                    }
                }
                Some(Transition::Follow {
                    target: &selected.target,
                    flow: &selected.id,
                    decision: (flows.len() == 2).then_some(selected.condition.is_some()),
                })
            }
            NodeKind::Rest | NodeKind::EventWait | NodeKind::Timer | NodeKind::Passive => None,
            NodeKind::Task => Some(Transition::ModelDecision),
            NodeKind::HumanTask => Some(Transition::HumanDecision),
            NodeKind::Python | NodeKind::Code => Some(Transition::Python),
            NodeKind::End => {
                let data = data.as_object()?;
                let mut values = Map::new();
                for field in &node.outputs {
                    if let Some(value) = data.get(field) {
                        if !self.variables.get(field)?.accepts(value) {
                            return None;
                        }
                        values.insert(field.clone(), value.clone());
                    }
                }
                Some(Transition::Finish {
                    values,
                    names: &node.outputs,
                })
            }
        }
    }

    pub(crate) fn python_inputs(&self, node: &str, data: &Value) -> Option<Map<String, Value>> {
        let node = self.nodes.get(node)?;
        if node.kind != NodeKind::Python && !node.calculation() {
            return None;
        }
        let mut selected = Map::new();
        for name in &node.inputs {
            if let Some(value) = data.get(name) {
                if !self.variables.get(name)?.accepts(value) {
                    return None;
                }
                selected.insert(name.clone(), value.clone());
            }
        }
        Some(selected)
    }

    pub(super) fn python_program(&self, key: &str) -> Option<(&str, bool, &'static str)> {
        let node = self.nodes.get(key)?;
        let phase = if node.calculation() {
            "calculation"
        } else if node.kind == NodeKind::Python {
            "activity"
        } else {
            return None;
        };
        Some((
            node.config.get("code")?.as_str()?,
            node.kind == NodeKind::If || node.config.get("dataset_code").is_some_and(|v| v == true),
            phase,
        ))
    }

    pub(super) fn python_capabilities(&self, key: &str) -> Option<BTreeMap<&str, (&str, &str)>> {
        let node = self.nodes.get(key)?;
        super::bpmn_linear_compiler::capabilities(node.config.get("capabilities"))
    }

    pub(super) fn python_output(
        &self,
        node: &str,
        receipt: &Value,
        data: &Value,
    ) -> Option<(Map<String, Value>, Transition<'_>)> {
        let (_, dataset, _) = self.python_program(node)?;
        if receipt.as_object()?.keys().any(|k| k != "output" && k != "output_files")
            || super::python_runner::output_files(receipt).is_none()
        {
            return None;
        }
        if self.nodes.get(node)?.kind == NodeKind::If {
            return Some((Map::new(), self.branch(node, receipt["output"].as_bool()?)?));
        }
        let mut output = receipt.get("output")?.as_object()?.clone();
        data.as_object()?;
        for (name, value) in &mut output {
            if !self.nodes.get(node)?.outputs.contains(name) {
                return None;
            }
            let variable = self.variables.get(name)?;
            if dataset {
                *value = data::pack(variable.kind, value)?;
            }
            if !variable.accepts(value) {
                return None;
            }
        }
        Some((output, self.unconditional(node)?))
    }
}

/// Record the decision alongside the canonical node completion event,
/// without embedding the unselected outputs.
pub(crate) fn branch_receipt(flow: &str, decision: bool) -> Value {
    json!({"flow":flow, "decision":decision})
}

#[cfg(test)]
mod tests {
    use super::{Plan, Transition, scalar_reply};
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn typed_conditions_can_compare_current_values_and_select_multiple_arms() {
        let graph = json!({
            "schema_version":"galaris.bpmn/v2", "token_semantics":"galaris",
            "variables":[{"name":"amount","type":"int","nullable":true},{"name":"valid","type":"bool","nullable":false}],
            "nodes":[{"id":"start","kind":"start","config":{},"title":"Start","x":0,"y":0},
                {"id":"gate","kind":"if","config":{},"title":"Gate","x":50,"y":0},
                {"id":"end","kind":"end","config":{},"title":"End","x":100,"y":0}],
            "flows":[{"id":"entry","source":"start","target":"gate","loop_return":false},
                {"id":"a","source":"gate","target":"end","condition":"data.amount.value >= 10 and data.valid.value","loop_return":false},
                {"id":"b","source":"gate","target":"end","condition":"not data.valid.value","loop_return":false},
                {"id":"fallback","source":"gate","target":"end","loop_return":false}]
        });
        let plan = Plan::from_frozen(&graph).unwrap();
        for (amount, valid, wanted) in [(12, true, "a"), (12, false, "b"), (9, true, "fallback")] {
            let data = json!({"amount":{"type":"int","value":amount},"valid":{"type":"bool","value":valid}});
            assert!(
                matches!(plan.transition("gate",&data),Some(Transition::Follow{flow,..}) if flow==wanted)
            );
        }
        assert!(plan.transition("gate", &json!({})).is_none());
    }

    #[test]
    fn human_file_replies_and_declared_inputs_require_separate_authority() {
        let field = json!({"name":"report","type":"File","nullable":false,"mime_type":"text/*"});
        let mut graph = json!({
            "schema_version":"galaris.bpmn/v2", "token_semantics":"galaris",
            "variables":[field], "actors":[{"id":"reviewer","name":"Reviewer","kind":"human","user_id":7}],
            "nodes":[{"id":"start","kind":"start","config":{},"title":"Start","x":0,"y":0},
                {"id":"review","kind":"human_task","outputs":["report"],"title":"Review","x":120,"y":0,
                 "config":{"actor":"reviewer","prompt":"Attach a report."}},
                {"id":"end","kind":"end","outputs":["report"],"config":{},"title":"End","x":250,"y":0}],
            "flows":[{"id":"a","source":"start","target":"review","loop_return":false},
                     {"id":"b","source":"review","target":"end","loop_return":false}]
        });
        let plan = Plan::from_frozen(&graph).unwrap();
        assert!(!plan.has_file_inputs());
        let raw = json!("synthetic://untrusted");
        assert!(scalar_reply(&field, &raw, false).is_none());
        assert!(super::human_reply(&field, &json!(null), false).is_none());
        assert!(super::human_reply(&field, &json!({"type":"string","value":raw}), true).is_none());
        let typed = super::human_reply(&field, &raw, false).unwrap();
        assert!(
            plan.input(json!({"report":typed}).as_object().unwrap())
                .is_err()
        );
        graph["variables"][0]["default"] = typed;
        assert!(Plan::from_frozen(&graph).is_none());
        graph["variables"][0] = field;
        graph["nodes"][0]["inputs"] = json!(["report"]);
        let plan = Plan::from_frozen_with_files(&graph, Uuid::new_v4()).unwrap();
        assert!(plan.has_file_inputs());
        assert!(plan.input(&Default::default()).is_err());
    }

    #[test]
    fn process_plan_file_inputs_bind_only_frozen_run_attachments() {
        let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
            xmlns:g="https://galaris.ai/bpmn/v1"><process id="Process" isExecutable="true">
            <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
              "variables":[{"name":"report","type":"File","nullable":false,"mime_type":"text/*"}]}
            </g:workflow></extensionElements>
            <startEvent id="Start"><extensionElements><g:variables>{"inputs":["report"],"outputs":[]}</g:variables>
              <g:config>{}</g:config></extensionElements></startEvent>
            <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["report"]}</g:variables>
              <g:config>{}</g:config></extensionElements></endEvent>
            <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
            </process></definitions>"#;
        let run = Uuid::new_v4();
        let file = Uuid::new_v4();
        let prefix = format!("galaris://processes/runs/{run}/attachments/");
        let uri = format!("{prefix}{file}");
        let supplied = json!({"report":{"type":"File","value":uri}});
        let (_, mut graph) = Plan::compile_with_files(xml, run).expect("reserved run");
        assert_eq!(graph["variables"][0]["mime_type"], "text/*");
        assert!(Plan::compile(xml).is_none());
        assert!(Plan::from_frozen(&graph).is_none());
        assert!(Plan::compile_with_files(&xml.replace("text/*", "bad"), run).is_none());
        let plan = Plan::from_frozen_with_files(&graph, run).unwrap();
        let data = json!(plan.input(supplied.as_object().unwrap()).unwrap());
        assert!(plan.files_unchanged(&supplied, &data));
        let Some(Transition::Finish { values, .. }) = plan.transition("End", &data) else {
            panic!("expected attachment in result")
        };
        assert_eq!(json!(values), supplied);
        let swapped =
            json!({"report":{"type":"File","value":format!("{prefix}{}",Uuid::new_v4())}});
        assert!(!plan.files_unchanged(&supplied, &swapped));
        assert!(plan.input(&Default::default()).is_err());
        for invalid in [
            json!({"type":"string","value":uri}),
            json!({"type":"File","value":null}),
            json!({"type":"File","value":format!("{uri}?copy")}),
            json!({"type":"File","value":format!("{prefix}{}",file.simple())}),
            json!({"type":"File","value":uri.replace(&run.to_string(), &Uuid::new_v4().to_string())}),
        ] {
            assert!(
                plan.input(json!({"report":invalid}).as_object().unwrap())
                    .is_err()
            );
        }
        graph["variables"][0]["nullable"] = json!(true);
        let nullable = Plan::from_frozen_with_files(&graph, run).unwrap();
        let empty = json!({"report":{"type":"File","value":null}});
        assert!(nullable.input(empty.as_object().unwrap()).is_ok());
        assert!(nullable.input(&Default::default()).is_err());
        assert!(scalar_reply(&graph["variables"][0], &empty["report"], true).is_none());
        graph["variables"][0]["default"] = supplied["report"].clone();
        let plan = Plan::from_frozen_with_files(&graph, Uuid::new_v4()).unwrap();
        assert!(plan.has_file_inputs());
        assert!(plan.input(&Default::default()).is_err());
        graph["variables"][0]["default"] = empty["report"].clone();
        assert!(Plan::from_frozen_with_files(&graph, run).is_some());
        graph["token_semantics"] = json!("galaris");
        graph["flows"][0]["target"] = json!("Review");
        graph["flows"].as_array_mut().unwrap().push(json!({
            "id":"Reviewed","source":"Review","target":"End","loop_return":false
        }));
        graph["nodes"].as_array_mut().unwrap().push(json!({
            "id":"Review","kind":"task","config":{"prompt":"Review"},"inputs":["report"],
            "title":"Review","x":10,"y":20
        }));
        let review = Plan::from_frozen_with_files(&graph, run).unwrap();
        let (_, prompt, selected) = review.agent_task("Review", &supplied).unwrap();
        assert_eq!(selected, supplied);
        assert!(prompt.contains(&uri));
        let other_run = Plan::from_frozen_with_files(&graph, Uuid::new_v4()).unwrap();
        assert!(other_run.agent_task("Review", &supplied).is_none());
    }

    #[test]
    fn calendar_starts_an_executable_standard_model_and_preserves_a_typed_default() {
        let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
            xmlns:g="https://galaris.ai/bpmn/v1"><process id="Process" isExecutable="true">
            <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
              "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}
            </g:workflow></extensionElements>
            <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
              <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
            <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables>
              <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
            <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
            </process></definitions>"#;
        let (plan, _) = Plan::compile(xml).expect("executable BPMN");
        let data = json!(plan.input(&Default::default()).unwrap());
        let ordinary = plan
            .launch_input(serde_json::from_value(json!({"amount":7})).unwrap(), false)
            .unwrap();
        assert_eq!(ordinary["amount"], json!({"type":"int","value":7}));
        assert!(
            plan.launch_input(serde_json::from_value(json!({"amount":7})).unwrap(), true)
                .is_err()
        );
        assert!(plan.is_local());
        assert!(matches!(
            plan.transition("Start", &data),
            Some(Transition::Follow {
                target: "End",
                flow: "Next",
                decision: None
            })
        ));
        let Some(Transition::Finish { values, .. }) = plan.transition("End", &data) else {
            panic!("end result")
        };
        assert_eq!(json!(values), data);
        assert!(
            Plan::compile(&xml.replace("isExecutable=\"true\"", "isExecutable=\"false\""))
                .is_none()
        );
        assert!(Plan::compile(&xml.replace("_launching_agent", "another_actor")).is_none());
    }
}
