//! Deterministic replay. The only possible activity result is the scenario's own
//! fixture or the result of another visible definition in the same snapshot.
use super::{Definitions, expressions, lab_simulation, list, values};
use crate::app::process::call_targets;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

struct Replay<'a> {
    definitions: &'a Definitions,
    responses: &'a Value,
    events: BTreeMap<&'a str, &'a Value>,
    ordinary: bool,
    explain: bool,
    steps: Vec<Value>,
    request: Option<Value>,
    error_code: Option<&'static str>,
}

pub(super) fn run(
    code: &str,
    definitions: &Definitions,
    graph: &Value,
    case: &Value,
    context: &Value,
    entry: Option<&str>,
    explain: bool,
) -> Value {
    let mut replay = Replay {
        definitions,
        responses: &case["responses"],
        events: context["events"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.as_str(), v))
            .collect(),
        ordinary: !context.is_null(),
        explain,
        steps: vec![],
        request: None,
        error_code: None,
    };
    let empty = json!({});
    let result = replay
        .visit(
            code,
            graph,
            case.get("input").unwrap_or(&empty),
            entry,
        )
        .and_then(|output| {
            if replay.events.is_empty() {
                Ok(output)
            } else {
                Err(format!(
                    "The simulation did not reach the event at {}",
                    replay.events.keys().copied().collect::<Vec<_>>().join(", ")
                ))
            }
        });
    let mut response = match result {
        Ok(output) => json!({"status":"success","output":output,"error":null}),
        Err(error) => json!({"status":"error","output":null,"error":error}),
    };
    response["steps"] = Value::Array(replay.steps);
    if let Some(request) = replay.request {
        response["request"] = request;
    }
    if let Some(code) = replay.error_code {
        response["error_code"] = json!(code);
    }
    response
}

fn name(node: &Value) -> &str {
    node["id"].as_str().unwrap_or_default()
}
fn title(node: &Value) -> &str {
    node["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name(node))
}
fn kind(node: &Value) -> &str {
    node["kind"].as_str().unwrap_or_default()
}
fn direct(node: &Value) -> bool {
    kind(node) == "call" && node["config"]["direct_call"] == true
}
fn selected(source: &Value, names: &Value) -> Value {
    Value::Object(
        list(names)
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|n| Some((n.to_owned(), source.get(n)?.clone())))
            .collect(),
    )
}
fn node<'g>(graph: &'g Value, id: &str) -> Result<&'g Value, String> {
    list(&graph["nodes"])
        .iter()
        .find(|n| name(n) == id)
        .ok_or_else(|| format!("Unknown Process node: {id}"))
}
fn outgoing<'g>(graph: &'g Value, current: &Value) -> Result<Vec<(&'g Value, &'g Value)>, String> {
    list(&graph["flows"])
        .iter()
        .filter(|f| f["source"] == current["id"])
        .map(|flow| {
            Ok((
                flow,
                node(graph, flow["target"].as_str().ok_or("Invalid flow target")?)?,
            ))
        })
        .collect()
}
fn entry_node<'g>(graph: &'g Value, entry: Option<&str>) -> Result<&'g Value, String> {
    let mut starts = list(&graph["nodes"])
        .iter()
        .filter(|n| kind(n) == "start" && n["start_event"].is_null());
    if let Some(id) = entry {
        return starts
            .find(|n| name(n) == id)
            .ok_or_else(|| format!("Unknown manual Start Event: {id}"));
    }
    let first = starts.next().ok_or("Simulation requires a single entry")?;
    if let Some(second) = starts.next() {
        return Err(format!(
            "Select a Start Event: {}",
            [first, second]
                .into_iter()
                .chain(starts)
                .map(name)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(first)
}

struct Frame<'a> {
    code: &'a str,
    graph: &'a Value,
    current: &'a Value,
    initial: Value,
    data: Value,
    results: Value,
    prefix: String,
    visited: HashMap<&'a str, HashSet<[u8; 32]>>,
}

impl<'a> Frame<'a> {
    fn new(
        code: &'a str,
        graph: &'a Value,
        inputs: &Value,
        entry: Option<&str>,
        ordinary: bool,
        prefix: String,
    ) -> Result<Self, String> {
        if graph["schema_version"] != "galaris.bpmn/v2" {
            return Err(format!("{code}: simulation requires typed variables"));
        }
        let current = entry_node(graph, entry)?;
        let initial = values::initial(graph, current, inputs, ordinary)?;
        Ok(Self {
            code,
            graph,
            current,
            data: initial.clone(),
            initial,
            results: json!({}),
            prefix,
            visited: HashMap::new(),
        })
    }

    fn observe(&mut self, events: usize) -> Result<(), String> {
        // Fixtures do not change during replay. At the same node the only
        // varying inputs are data, previous outputs and unconsumed events.
        // Ordinary acyclic paths need no serialization or copies.
        let key = name(self.current);
        if let Some(history) = self.visited.get_mut(key) {
            let mut state = Sha256::new();
            serde_json::to_writer(&mut state, &(&self.data, &self.results, events))
                .map_err(|error| error.to_string())?;
            if !history.insert(state.finalize().into()) {
                return Err(format!(
                    "{}{key}: simulation repeats the same state",
                    self.prefix
                ));
            }
        } else {
            self.visited.insert(key, HashSet::new());
        }
        Ok(())
    }
}

enum Action<'g> {
    Call(Frame<'g>, usize),
    Return(Value),
}

impl<'g> Replay<'g> {
    fn missing(&mut self, location: &str, node: &Value, variables: Vec<Value>) -> String {
        self.request = Some(json!({"node":location,"title":title(node),"variables":variables}));
        format!("{location}: supply a synthetic response for this activity")
    }

    fn failure(&mut self, code: &'static str, location: &str, message: &str) -> String {
        self.error_code = Some(code);
        format!("{location}: {message}")
    }

    fn inject<'node>(
        &mut self,
        location: &str,
        current: &Value,
        edges: &[(&'node Value, &'node Value)],
        step: usize,
    ) -> Result<Option<&'node Value>, String> {
        let mut options = Vec::new();
        if matches!(kind(current), "rest" | "tool_call") {
            options.push(json!({"kind":"service_refused"}));
        }
        if kind(current) == "rest" {
            options.push(json!({"kind":"rest_denied"}));
        }
        if direct(current) && !list(&current["outputs"]).is_empty() {
            options.push(json!({"kind":"missing_output"}));
        }
        if kind(current) == "human_task" {
            for (_, target) in edges {
                if kind(target) == "timer_boundary" && target["cancel_activity"] != false {
                    options.push(json!({"kind":"human_timeout","boundary_id":name(target),"title":title(target)}));
                }
            }
        }
        let event = self.events.remove(location);
        if let Some(event) = event
            && !options
                .iter()
                .any(|o| o["kind"] == event["kind"] && o["boundary_id"] == event["boundary_id"])
        {
            return Err(format!(
                "{location}: the simulated event is unavailable at this activity"
            ));
        }
        if self.explain && !options.is_empty() {
            self.steps[step]["events"] = Value::Array(options);
        }
        let Some(event) = event else { return Ok(None) };
        let target = match kind(event) {
            "human_timeout" => edges
                .iter()
                .find(|(_, n)| n["id"] == event["boundary_id"])
                .map(|(_, n)| *n)
                .ok_or("Unknown timer boundary")?,
            "rest_denied" => {
                let handler = |code: &Value| {
                    edges
                        .iter()
                        .find(|(_, n)| {
                            kind(n) == "error_boundary" && n["config"]["error_code"] == *code
                        })
                        .map(|(_, n)| *n)
                };
                handler(&json!("rest_http_error"))
                    .or_else(|| handler(&Value::Null))
                    .ok_or_else(|| {
                        self.failure("rest_http_error", location, "REST API returned HTTP 403")
                    })?
            }
            "service_refused" => {
                return Err(self.failure(
                    "node_failed",
                    location,
                    "Service refused this activity before dispatch",
                ));
            }
            "missing_output" => {
                let names = list(&current["outputs"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>();
                return Err(self.failure(
                    "missing_called_output",
                    location,
                    &format!("Called Process did not produce: {}", names.join(", ")),
                ));
            }
            _ => return Err("Unknown simulation event".into()),
        };
        if self.explain {
            self.steps[step]["route"] =
                json!({"target":name(target),"title":title(target),"tests":[]});
        }
        Ok(Some(target))
    }

    fn visit(
        &mut self,
        code: &'g str,
        graph: &'g Value,
        inputs: &Value,
        entry: Option<&str>,
    ) -> Result<Value, String> {
        let mut frame = Frame::new(code, graph, inputs, entry, self.ordinary, String::new())?;
        let mut callers = Vec::new();
        let mut returned = None;
        loop {
            match self.advance(&mut frame, returned.take())? {
                Action::Call(child, step) => {
                    // A fixture keyed by a deeper path may still change a
                    // recursive call's outcome. Otherwise an identical active
                    // invocation can never return on this synthetic input.
                    let has_fixture = |parent: &Frame<'_>| {
                        self.responses
                            .as_object()
                            .into_iter()
                            .flat_map(|map| map.keys().map(String::as_str))
                            .chain(self.events.keys().copied())
                            .any(|key| key.starts_with(&parent.prefix))
                    };
                    if !has_fixture(&child)
                        && std::iter::once(&frame)
                            .chain(callers.iter().map(|(parent, _)| parent))
                            .any(|parent| {
                                parent.code == child.code
                                    && parent.initial == child.initial
                                    && std::ptr::eq(parent.graph, child.graph)
                                    && !has_fixture(parent)
                            })
                    {
                        return Err(format!("Invalid simulation call chain: {}", child.prefix));
                    }
                    callers.push((frame, step));
                    frame = child;
                }
                Action::Return(output) => {
                    let Some((parent, step)) = callers.pop() else {
                        return Ok(output);
                    };
                    frame = parent;
                    returned = Some((step, output));
                }
            }
        }
    }

    fn advance(
        &mut self,
        frame: &mut Frame<'g>,
        mut returned: Option<(usize, Value)>,
    ) -> Result<Action<'g>, String> {
        let graph = frame.graph;
        loop {
            let current = frame.current;
            let location = format!("{}{}", frame.prefix, name(current));
            let activity = kind(current);
            let edges = outgoing(graph, current)?;
            let mut decision = Value::Null;
            let step;
            let result;
            if let Some((caller, output)) = returned.take() {
                step = caller;
                result = self.called_output(current, &location, output)?;
            } else {
                frame.observe(self.events.len())?;
                step = self.steps.len();
                if ["body", "global_task", "multi_instance", "standard_loop"]
                    .iter()
                    .any(|k| !current[*k].is_null())
                {
                    return Err(format!(
                        "{location}: this composite activity is unavailable in simulation"
                    ));
                }
                self.steps.push(json!({"node":location,"title":title(current),"kind":activity,
                    "simulated":!matches!(activity,"start"|"end"|"event_none"|"link_throw"|"link_catch")}));
                let injected = self.inject(&location, current, &edges, step)?;
                if let Some(target) = injected {
                    frame.current = target;
                    continue;
                }
                let fields = values::declarations(graph, current);
                result = if activity == "end" {
                    if !current["end_event"].is_null() {
                        return Err(format!(
                            "{location}: this End Event is unavailable in simulation"
                        ));
                    }
                    let output = values::patch(
                        &fields,
                        &selected(&frame.data, &current["outputs"]),
                        &format!("{location}.output"),
                        false,
                    )?;
                    if self.explain {
                        self.steps[step]["values"] = output.clone();
                    }
                    return Ok(Action::Return(output));
                } else if direct(current) {
                    let (code, target, supplied) =
                        self.called_inputs(current, &location, &fields, &frame.data)?;
                    let child =
                        Frame::new(code, target, &supplied, None, false, format!("{location}/"))?;
                    return Ok(Action::Call(child, step));
                } else if matches!(
                    activity,
                    "task"
                        | "human_task"
                        | "code"
                        | "python"
                        | "program"
                        | "rest"
                        | "tool_call"
                        | "call"
                        | "send_task"
                        | "receive_task"
                        | "message_throw"
                        | "signal_throw"
                ) || activity == "if" && current["config"]["mode"].is_string()
                {
                    let response = self.responses.get(&location);
                    if response.is_none()
                        && (!fields.is_empty() || matches!(activity, "human_task" | "if"))
                    {
                        return Err(self.missing(&location, current, fields));
                    }
                    let output = values::patch(
                        &fields,
                        response.unwrap_or(&json!({})),
                        &format!("{location}.response"),
                        self.ordinary,
                    )?;
                    if activity == "if" {
                        decision = output.get("decision").ok_or_else(|| {
                            format!(
                                "{}.decision.decision: missing requested variable",
                                name(current)
                            )
                        })?["value"]
                            .clone();
                        json!({})
                    } else {
                        output
                    }
                } else if matches!(
                    activity,
                    "start" | "event_none" | "timer" | "timer_boundary" | "error_boundary" | "if"
                ) {
                    json!({})
                } else {
                    return Err(format!(
                        "{location}: {activity} is unavailable in simulation"
                    ));
                };
            }
            if self.explain && result.as_object().is_some_and(|o| !o.is_empty()) {
                self.steps[step]["values"] = result.clone();
            }
            if let Some(fields) = result.as_object() {
                frame
                    .data
                    .as_object_mut()
                    .ok_or("Invalid simulation data")?
                    .extend(fields.clone());
            }
            frame.results[name(current)] = result;
            let evidence = self
                .explain
                .then(|| &mut self.steps[step]);
            let Some(target) = route(
                current,
                &edges,
                &frame.data,
                &frame.initial,
                &frame.results,
                &decision,
                evidence,
            )?
            else {
                return Ok(Action::Return(json!({})));
            };
            frame.current = target;
        }
    }

    fn called_inputs(
        &mut self,
        current: &'g Value,
        location: &str,
        outputs: &[Value],
        data: &Value,
    ) -> Result<(&'g str, &'g Value, Value), String> {
        let unavailable =
            || format!("{location}: the called Process is unavailable for simulation");
        let code = lab_simulation::call_code(current).ok_or_else(unavailable)?;
        let target = self.definitions.get(code).ok_or_else(unavailable)?;
        if target["schema_version"] != "galaris.bpmn/v2" {
            return Err("The called process must be executable and use typed variables".into());
        }
        let entry = entry_node(target, None)?;
        let variables = list(&target["variables"]);
        for dest in outputs {
            if !variables.iter().any(|source| {
                source["name"] == dest["name"]
                    && call_targets::accepts(dest, source)
                    && list(&target["nodes"])
                        .iter()
                        .any(|n| kind(n) == "end" && list(&n["outputs"]).contains(&source["name"]))
            }) {
                return Err(format!(
                    "Incompatible output variable {}",
                    dest["name"].as_str().unwrap_or_default()
                ));
            }
        }
        let declared: Vec<_> = list(&entry["inputs"])
            .iter()
            .filter_map(|n| variables.iter().find(|v| v["name"] == *n).cloned())
            .collect();
        let mut supplied = values::patch(
            &declared,
            self.responses.get(location).unwrap_or(&json!({})),
            &format!("{location}.response"),
            self.ordinary,
        )?;
        for field in &declared {
            let name = field["name"].as_str().ok_or("Invalid called input")?;
            if supplied.get(name).is_none()
                && list(&current["inputs"]).contains(&field["name"])
                && data.get(name).is_some()
                && let Ok(value) = values::patch(
                    std::slice::from_ref(field),
                    &json!({(name):data[name]}),
                    &format!("{location}.input"),
                    false,
                )
            {
                supplied[name] = value[name].clone();
            }
        }
        let missing: Vec<_> = declared
            .into_iter()
            .filter(|f| {
                f["default"].is_null()
                    && supplied
                        .get(f["name"].as_str().unwrap_or_default())
                        .is_none()
            })
            .collect();
        if !missing.is_empty() {
            return Err(self.missing(location, current, missing));
        }
        Ok((code, target, supplied))
    }

    fn called_output(
        &mut self,
        current: &Value,
        location: &str,
        output: Value,
    ) -> Result<Value, String> {
        let mut missing: Vec<_> = list(&current["outputs"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|n| output.get(*n).is_none())
            .collect();
        if !missing.is_empty() {
            missing.sort();
            return Err(self.failure(
                "missing_called_output",
                location,
                &format!("Called Process did not produce: {}", missing.join(", ")),
            ));
        }
        Ok(selected(&output, &current["outputs"]))
    }
}

fn route<'g>(
    current: &Value,
    edges: &[(&'g Value, &'g Value)],
    data: &Value,
    initial: &Value,
    results: &Value,
    decision: &Value,
    evidence: Option<&mut Value>,
) -> Result<Option<&'g Value>, String> {
    let mut chosen = None;
    let mut tests = Vec::new();
    let mut ordinary = edges
        .iter()
        .copied()
        .filter(|(_, target)| !kind(target).ends_with("_boundary"));
    if kind(current) == "if" {
        let mut fallback = None;
        let filtered;
        let (data, initial) = if current["config"]["mode"].is_null() {
            filtered = (
                selected(data, &current["inputs"]),
                selected(initial, &current["inputs"]),
            );
            (&filtered.0, &filtered.1)
        } else {
            (data, initial)
        };
        for (flow, target) in ordinary {
            if let Some(condition) = flow["condition"].as_str() {
                let (matched, values) =
                    expressions::evaluate(condition, data, initial, results, decision)?;
                if evidence.is_some() {
                    tests.push(json!({"condition":condition,"matched":matched,"values":values}));
                }
                if matched {
                    chosen = Some(target);
                    break;
                }
            } else if fallback.is_none() {
                fallback = Some(target);
            }
        }
        chosen = chosen.or(fallback);
    } else {
        chosen = ordinary.next().map(|(_, n)| n);
        if ordinary.next().is_some() {
            return Err(format!(
                "{}: concurrent paths are unavailable in simulation",
                name(current)
            ));
        }
    }
    if let Some(step) = evidence {
        step["route"] = json!({"target":chosen.map(name),"title":chosen.map(title),"tests":tests});
    }
    Ok(chosen)
}
