//! Closed, case-local Lab simulation. Model proposals are data only. No tool
//! binding, service lookup or business effect is reachable from this recorder.
use super::super::{
    RunClaim,
    inference::{self, Outcome},
};
use crate::{app::lab::datasets::preview::executor::candidate, core::http::AppState};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

const INVALID: &str = "Invalid frozen Lab executor input";
const INVENTORY: &str = "Simulated tool contracts must match the declared available inventory";
const LIMIT: &str = "Lab executor tool call limit exceeded";

pub(super) fn supports(mechanism: &str, _decision: bool) -> bool {
    matches!(
        mechanism,
        "conversation_executor" | "voice_executor" | "work_executor"
    )
}

fn builtin(kind: &str, requested: &[&str]) -> Vec<Value> {
    let spec = |name: &str, description: &str, required: &str, properties: Value| {
        json!({
            "name":name,"description":description,
            "parameters":{"type":"object","additionalProperties":false,
                "properties":properties,"required":[required]}
        })
    };
    let optional = json!({"anyOf":[{"type":"object","additionalProperties":true},{"type":"null"}],"default":null});
    if kind == "work" {
        return vec![spec(
            "executor_tool_call",
            "Record a representative Work tool call without performing its effect.",
            "tool_name",
            json!({"tool_name":{"type":"string"},"arguments":optional}),
        )];
    }
    let (run, run_desc) = if requested.contains(&"work_submit") {
        (
            "work_submit",
            "Replay the historic admission tool for a saved benchmark.",
        )
    } else {
        (
            "work_run",
            "Record a proposed background Work without creating one.",
        )
    };
    let (get, get_desc) = if requested.contains(&"work_status") {
        (
            "work_status",
            "Replay the historic status tool for a saved benchmark.",
        )
    } else {
        (
            "work_get",
            "Return a deterministic effect-free Work status.",
        )
    };
    vec![
        spec(
            "memory_search",
            "Effect-free benchmark recorder for the production memory-search contract.",
            "query",
            json!({"query":{"type":"string"},"limit":{"type":"integer","default":5}}),
        ),
        spec(
            run,
            run_desc,
            "objective",
            json!({"objective":{"type":"string"},"label":{"type":"string","default":""}}),
        ),
        spec(
            get,
            get_desc,
            "work_id",
            json!({"work_id":{"type":"string"}}),
        ),
        spec(
            "file_list",
            "Return an empty resource collection for the conversation benchmark.",
            "uri",
            json!({"uri":{"type":"string"}}),
        ),
        spec(
            "file_read",
            "Record resource reads without accessing production state.",
            "uri",
            json!({"uri":{"type":"string"}}),
        ),
        spec(
            "process_start_conversation",
            "Record a proposed Process launch without starting it.",
            "workflow_id",
            json!({"workflow_id":{"type":"string"},"input":optional}),
        ),
    ]
}

fn properties(spec: &Value) -> Value {
    let mut defaults = json!({});
    if let Some(fields) = spec["parameters"]["properties"].as_object() {
        for (key, field) in fields {
            if let Some(value) = field.get("default") {
                defaults[key] = value.clone();
            }
        }
    }
    defaults
}

pub(super) fn defaults(kind: &str, catalog: &Value) -> Value {
    let mut result = json!({});
    let fallback;
    let specs = if let Some(specs) = catalog.as_array().filter(|v| !v.is_empty()) {
        specs
    } else {
        fallback = builtin(kind, &[]);
        &fallback
    };
    for spec in specs {
        if let Some(name) = spec["name"].as_str() {
            result[name] = properties(spec);
        }
    }
    result
}

pub(super) fn contains(actual: &Value, expected: &Value) -> bool {
    if let Some(fields) = expected.as_object() {
        actual.is_object()
            && fields
                .iter()
                .all(|(k, v)| actual.get(k).is_some_and(|a| contains(a, v)))
    } else {
        actual == expected
    }
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn simulated(name: &str, args: &Value) -> Result<Value, &'static str> {
    Ok(match name {
        "executor_tool_call" => {
            json!({"tool_name":args["tool_name"],"arguments":args["arguments"].as_object().cloned().unwrap_or_default(),"success":true,"benchmark":true})
        }
        "memory_search" => {
            json!({"query":args["query"],"limit":args.get("limit").and_then(Value::as_i64).unwrap_or(5),"items":[],"benchmark":true})
        }
        "work_run" | "work_submit" => {
            json!({"created":true,"work_uri":"galaris://work/00000000-0000-0000-0000-000000000001",
            "status":"CREATE","objective":args["objective"],"label":args["label"].as_str().unwrap_or(""),"benchmark":true})
        }
        "work_get" | "work_status" => {
            let id = args["work_id"].as_str().ok_or(INVALID)?;
            let id = id.strip_prefix("galaris://work/").unwrap_or(id);
            json!({"work_uri":format!("galaris://work/{id}"),"status":"RUNNING","benchmark":true})
        }
        "file_list" => json!({"uri":args["uri"],"entries":[],"benchmark":true}),
        "file_read" => json!({"uri":args["uri"],"content":"","benchmark":true}),
        "process_start_conversation" => {
            json!({"created":true,"run_id":"00000000-0000-0000-0000-000000000002",
            "workflow_id":args["workflow_id"],"input":args["input"].as_object().cloned().unwrap_or_default(),"benchmark":true})
        }
        _ => return Err(INVENTORY),
    })
}

/// Validate a synthetic reference against the same case-local receipts as a candidate.
/// Recorded built-ins bind their signatures and may have unscripted results. A catalog
/// tool, by contrast, must reproduce the exact argument-scoped simulation.
pub(in crate::app::lab) fn validate_reference(
    kind: &str,
    native: &Value,
    output: &Value,
) -> Result<(), &'static str> {
    let mut simulation = Simulation::new(kind, native)?;
    let calls = output["tool_calls"].as_array().ok_or(INVALID)?;
    let results = output["tool_results"].as_array().ok_or(INVALID)?;
    if calls.len() != results.len() {
        return Err("Every tool call has its own matching recorded result");
    }
    for (call, result) in calls.iter().zip(results) {
        let name = call["name"].as_str().ok_or(INVALID)?;
        let args = &call["arguments"];
        if result["name"] != name || result["arguments"] != *args {
            return Err("Tool evidence must match the simulated calls in order");
        }
        let schema = simulation
            .schemas
            .get(name)
            .ok_or("Use only the simulated tools available to this executor")?;
        if simulation.catalog {
            if !schema.is_valid(args) {
                return Err("Invalid simulated tool arguments");
            }
            if simulation.take(name, args)? != result["result"] {
                return Err("Reference tool results must match the argument-scoped fixtures");
            }
            continue;
        }
        let spec = simulation.functions["tools"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .find(|tool| tool["function"]["name"] == name)
            .ok_or(INVALID)?;
        let signature = &spec["function"]["parameters"];
        if signature["required"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .any(|k| k.as_str().is_none_or(|key| args.get(key).is_none()))
            || args
                .as_object()
                .ok_or(INVALID)?
                .keys()
                .any(|k| signature["properties"].get(k).is_none())
        {
            return Err("Invalid simulated tool arguments");
        }
        let selected = if name == "executor_tool_call" {
            args["tool_name"].as_str().ok_or(INVALID)?
        } else {
            name
        };
        let fixture = if simulation.fixtures.contains_key(selected) {
            selected
        } else {
            name
        };
        if let Some(items) = simulation.fixtures.get_mut(fixture)
            && (items.is_empty() || items.remove(0).1 != result["result"])
        {
            return Err("Reference tool results must match the configured response fixtures");
        }
    }
    Ok(())
}

struct Simulation {
    catalog: bool,
    available: HashSet<String>,
    schemas: HashMap<String, jsonschema::Validator>,
    fixtures: BTreeMap<String, Vec<(Value, Value)>>,
    written: HashMap<String, Value>,
    functions: Value,
    limit: usize,
    calls: Vec<Value>,
    transcript: Vec<Value>,
}

impl Simulation {
    fn new(kind: &str, input: &Value) -> Result<Self, &'static str> {
        if ["available_tools", "tool_catalog"].iter().any(|&field| {
            input
                .get(field)
                .is_some_and(|v| !v.is_null() && !v.is_array())
        }) || ["tool_responses", "tool_response_arguments"]
            .iter()
            .any(|&field| {
                input
                    .get(field)
                    .is_some_and(|v| !v.is_null() && !v.is_object())
            })
        {
            return Err(INVALID);
        }
        let available = input["available_tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|name| name.as_str().ok_or(INVENTORY))
            .collect::<Result<Vec<_>, _>>()?;
        let limit = input
            .get("tool_calls_limit")
            .map_or(Some(3), Value::as_u64)
            .filter(|n| (1..=20).contains(n))
            .ok_or(INVALID)? as usize;
        let catalog = input["tool_catalog"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        let specs = if catalog {
            input["tool_catalog"].as_array().ok_or(INVENTORY)?.clone()
        } else {
            builtin(kind, &available)
        };
        let mut tools = Vec::new();
        let mut schemas = HashMap::new();
        for spec in specs {
            let name = spec["name"].as_str().ok_or(INVENTORY)?;
            if kind != "work" && !available.contains(&name) {
                continue;
            }
            let schema = &spec["parameters"];
            if schema["type"] != "object"
                || name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || schemas.contains_key(name)
                || tools.len() >= 128
            {
                return Err(INVENTORY);
            }
            schemas.insert(
                name.to_owned(),
                jsonschema::validator_for(schema).map_err(|_| INVENTORY)?,
            );
            tools.push(json!({"type":"function","function":{"name":name,
                "description":spec["description"].as_str().unwrap_or(""),"parameters":schema}}));
        }
        let available: HashSet<_> = available.into_iter().map(str::to_owned).collect();
        if catalog
            && (schemas.len() != available.len()
                || !available.iter().all(|n| schemas.contains_key(n)))
        {
            return Err(INVENTORY);
        }
        let guards = &input["tool_response_arguments"];
        let responses = &input["tool_responses"];
        if let Some(fields) = guards.as_object()
            && fields
                .keys()
                .any(|name| !catalog || responses.get(name).is_none())
        {
            return Err(INVENTORY);
        }
        let mut fixtures = BTreeMap::new();
        for (name, values) in responses.as_object().into_iter().flatten() {
            if !(schemas.contains_key(name) || kind == "work" && available.contains(name)) {
                return Err(INVENTORY);
            }
            let values = values.as_array().ok_or(INVALID)?;
            let args = guards.get(name).map(Value::as_array);
            if let Some(args) = args
                && args.is_none_or(|v| v.len() != values.len() || !v.iter().all(Value::is_object))
            {
                return Err("Fixture argument guards must align with their response sequence");
            }
            fixtures.insert(
                name.clone(),
                values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        (
                            args.flatten().map_or_else(|| json!({}), |a| a[i].clone()),
                            v.clone(),
                        )
                    })
                    .collect(),
            );
        }
        Ok(Self {
            catalog,
            available,
            schemas,
            fixtures,
            written: HashMap::new(),
            functions: json!({"tools":tools,"messages":[],"parallel_tool_calls":false}),
            limit,
            calls: Vec::new(),
            transcript: Vec::new(),
        })
    }

    fn take(&mut self, name: &str, args: &Value) -> Result<Value, &'static str> {
        let schema = self.schemas.get(name).ok_or(INVENTORY)?;
        if let Err(error) = schema.validate(args) {
            if !self.catalog {
                return Err("Invalid simulated tool arguments");
            }
            let detail = format!(
                "Validation failed: {error} (path: {})",
                error.instance_path()
            )
            .chars()
            .take(500)
            .collect::<String>();
            return Ok(json!({"success":false,"error":"invalid_tool_arguments","detail":detail}));
        }
        if !self.catalog {
            let selected = if name == "executor_tool_call" {
                let tool = args["tool_name"].as_str().ok_or(INVALID)?;
                if !self.available.contains(tool) {
                    return Err("The selected work item tool is unavailable");
                }
                tool
            } else {
                name
            };
            let fixture = if self.fixtures.contains_key(selected) {
                selected
            } else {
                name
            };
            if let Some(items) = self.fixtures.get_mut(fixture) {
                if items.is_empty() {
                    return Err("The tool response fixture is exhausted");
                }
                return Ok(items.remove(0).1);
            }
            return simulated(name, args);
        }
        let uri = args["uri"].as_str();
        let result = if let Some(items) = self.fixtures.get_mut(name)
            && let Some(index) = items.iter().position(|(guard, _)| contains(args, guard))
        {
            if name == "file_read"
                && let Some(uri) = uri
            {
                self.written.remove(uri);
            }
            items.remove(index).1
        } else if name == "file_read"
            && let Some(item) = uri.and_then(|uri| self.written.get(uri))
        {
            item.clone()
        } else {
            json!({"success":false,"error":"simulation_fixture_unavailable"})
        };
        if matches!(name, "file_create" | "file_edit")
            && result.is_object()
            && result["success"] != false
            && !truthy(&result["error"])
            && args["content"].is_string()
            && let Some(target) = result["uri"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| if name == "file_edit" { uri } else { None })
        {
            self.written.insert(target.to_owned(),json!({"uri":target,"content":args["content"],"revision":result["revision"],"complete":true}));
        }
        Ok(result)
    }

    fn record(&mut self, proposal: &Value) -> Result<(), &'static str> {
        if self.calls.len() >= self.limit {
            return Err(LIMIT);
        }
        let id = proposal["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(INVALID)?;
        let name = proposal["name"].as_str().ok_or(INVALID)?;
        let args = &proposal["arguments"];
        if !args.is_object() {
            return Err(INVALID);
        }
        let result = self.take(name, args)?;
        self.calls.push(json!({"name":name,"arguments":args}));
        self.transcript
            .push(json!({"name":name,"arguments":args,"result":result}));
        let history = self.functions["messages"].as_array_mut().ok_or(INVALID)?;
        history.push(
            json!({"role":"assistant","tool_calls":[{"id":id,"type":"function",
            "function":{"name":name,"arguments":args.to_string()}}]}),
        );
        let content = result
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| result.to_string());
        history.push(json!({"role":"tool","tool_call_id":id,"content":content}));
        Ok(())
    }

    fn finish(self, text: &str) -> Value {
        let any = |names: &[&str]| {
            self.calls
                .iter()
                .any(|c| c["name"].as_str().is_some_and(|n| names.contains(&n)))
        };
        let action = if self.calls.is_empty() {
            "reply"
        } else if any(&["work_submit"])
            || self
                .calls
                .iter()
                .any(|call| call["name"] == "work_run" && call["arguments"]["agent_id"].is_null())
        {
            "start_work"
        } else if any(&["process_start_conversation"]) {
            "start_process"
        } else if any(&["work_get", "work_status"]) {
            "read_status"
        } else {
            "use_tool"
        };
        json!({"action":action,"response":text,"tool_calls":self.calls,"tool_results":self.transcript})
    }
}

fn frozen(run: &RunClaim) -> Result<(&str, String, Simulation), &'static str> {
    let snapshot = run.case_snapshot.as_ref().ok_or(INVALID)?;
    let native = &snapshot["resolved_input"];
    let kind = run.mechanism.strip_suffix("_executor").ok_or(INVALID)?;
    let system = snapshot["prompts"]["system_markdown"]
        .as_str()
        .ok_or("Executor benchmarks require a frozen system prompt")?;
    let prompt = candidate(kind, native).map_err(|_| INVALID)?;
    Ok((system, prompt, Simulation::new(kind, native)?))
}

pub(super) async fn evaluate(
    state: &AppState,
    run: &RunClaim,
    observations: &mut Value,
) -> Outcome {
    let (system, prompt, mut simulation) = match frozen(run) {
        Ok(value) => value,
        Err(message) => {
            return Outcome {
                output: Err(message.into()),
                accounting: inference::empty_accounting(),
                cost: 0.0,
            };
        }
    };
    let mut cost = 0.0;
    let mut receipts = Vec::new();
    let started = std::time::Instant::now();
    let mut first_output = None;
    let mut first_text = None;
    let output = loop {
        if state.shutdown.is_cancelled() {
            break Err("Lab executor cancelled".into());
        }
        let offset = started.elapsed().as_secs_f64();
        let result = Box::pin(inference::tool_turn(
            state,
            run,
            system,
            &prompt,
            &simulation.functions,
        ))
        .await;
        cost += result.cost;
        if let Some(time) = result.accounting["lab_first_output_seconds"].as_f64() {
            first_output.get_or_insert(offset + time);
        }
        if let Some(time) = result.accounting["lab_first_text_seconds"].as_f64() {
            first_text.get_or_insert(offset + time);
        }
        receipts.push(result.accounting);
        match result.output {
            Err(message) => break Err(message),
            Ok(Value::String(text)) => {
                // Physical token timestamps are optional. Never substitute total latency.
                observations["performance"] = json!({"version":"lab-executor-stream/v1",
                    "first_output_seconds":first_output,"first_text_seconds":first_text});
                break Ok(simulation.finish(&text));
            }
            Ok(response) => {
                let Some([call]) = response["tool_calls"].as_array().map(Vec::as_slice) else {
                    break Err("Expected exactly one simulated function proposal".into());
                };
                if let Err(message) = simulation.record(call) {
                    break Err(message.into());
                }
            }
        }
    };
    Outcome {
        output,
        cost,
        accounting: inference::merge_accounting(&receipts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> Value {
        let mut data = json!({"available_tools":["file_read","file_edit"],"tool_responses":{
            "file_edit":[{"uri":"document://synthetic","revision":2}],
            "file_read":[{"success":false,"error":"permission_denied"},{"content":"Other"}]},
            "tool_response_arguments":{
                "file_edit":[{"revision":1}],
                "file_read":[{"uri":"document://synthetic","verify":true},{"uri":"document://other"}]}});
        data["tool_catalog"]=json!(["file_read","file_edit"].map(|name|json!({
            "name":name,"parameters":{"type":"object","properties":{"uri":{"type":"string"}},"required":["uri"]}
        })));
        data
    }

    #[test]
    fn executor_catalog_guards_replay_receipts_and_expire_written_content() {
        let mut sim = Simulation::new("work", &catalog()).unwrap();
        let uri = "document://synthetic";
        assert_eq!(
            sim.take(
                "file_edit",
                &json!({"uri":uri,"revision":true,"content":"bad"})
            )
            .unwrap()["success"],
            false
        );
        assert_eq!(
            sim.take("file_edit", &json!({"revision":1})).unwrap()["error"],
            "invalid_tool_arguments"
        );
        assert_eq!(
            sim.take(
                "file_edit",
                &json!({"uri":uri,"revision":1,"content":"saved"})
            )
            .unwrap()["revision"],
            2
        );
        assert_eq!(
            sim.take("file_read", &json!({"uri":"document://other"}))
                .unwrap()["content"],
            "Other"
        );
        assert_eq!(
            sim.take("file_read", &json!({"uri":uri})).unwrap(),
            json!({"uri":uri,"content":"saved","revision":2,"complete":true})
        );
        assert_eq!(
            sim.take("file_read", &json!({"uri":uri,"verify":true}))
                .unwrap()["error"],
            "permission_denied"
        );
        assert_eq!(
            sim.take("file_read", &json!({"uri":uri})).unwrap()["error"],
            "simulation_fixture_unavailable"
        );
        let mut invalid = catalog();
        invalid["tool_response_arguments"]["file_read"] = json!([]);
        assert!(Simulation::new("work", &invalid).is_err());
    }

    #[test]
    fn executor_proposals_are_bounded_and_never_receive_the_case_oracle() {
        let run = RunClaim {
            mechanism: "conversation_executor".into(),
            case_snapshot: Some(json!({
                "prompts":{"system_markdown":"Frozen instructions"},
                "expected_output":{"response":"Private answer"},
                "resolved_input":{"message":"Request","language":"en","tool_calls_limit":2,
                    "available_tools":["work_run","work_get"],
                    "tool_responses":{"work_get":[{"status":"Fixture status"}]}}
            })),
            ..Default::default()
        };
        let (system, prompt, mut sim) = frozen(&run).unwrap();
        assert_eq!(system, "Frozen instructions");
        assert!(!prompt.contains("Private answer"));
        assert!(!prompt.contains("Fixture status"));
        assert!(!sim.functions.to_string().contains("Fixture status"));
        assert!(
            sim.record(&json!({"id":"blocked","name":"file_read","arguments":{}}))
                .is_err()
        );
        let query = json!({"id":"status","name":"work_get","arguments":{"work_id":"sample"}});
        sim.record(&query).unwrap();
        assert!(sim.functions.to_string().contains("Fixture status"));
        assert_eq!(
            sim.take("work_get", &query["arguments"]).unwrap_err(),
            "The tool response fixture is exhausted"
        );
        sim.record(
            &json!({"id":"run","name":"work_run","arguments":{"objective":"Synthetic request"}}),
        )
        .unwrap();
        assert_eq!(sim.record(&query).unwrap_err(), LIMIT);
        let output = sim.finish("Done");
        assert_eq!(output["action"], "start_work");
        assert_eq!(output["tool_results"][1]["result"]["benchmark"], true);
        assert_eq!(
            output["tool_calls"][1]["arguments"],
            json!({"objective":"Synthetic request"})
        );
    }

    #[test]
    fn executor_work_recorder_selects_declared_tool_fixtures_only() {
        let mut sim = Simulation::new(
            "work",
            &json!({"available_tools":["send_report"],
            "tool_responses":{"send_report":[{"success":false}]}}),
        )
        .unwrap();
        let args = json!({"tool_name":"send_report","arguments":{"id":1}});
        assert_eq!(
            sim.take("executor_tool_call", &args).unwrap(),
            json!({"success":false})
        );
        assert!(
            sim.take("executor_tool_call", &json!({"tool_name":"send_other"}))
                .is_err()
        );
        assert_eq!(defaults("voice", &Value::Null)["memory_search"]["limit"], 5);
        assert_eq!(sim.finish("No action")["action"], "reply");
    }
}

#[cfg(test)]
mod postgres;
