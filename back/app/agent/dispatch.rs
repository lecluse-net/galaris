//! Dispatcher policy for model-generated decisions.

use std::io::{BufRead, Write};

use galaris_llm::structured;
use galaris_runtime_protocol::receive;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Dispatch {
    schema: Value,
    #[serde(flatten)]
    request: structured::Request,
}

fn allowed(schema: &Value, candidate: &Value) -> bool {
    let Some(fields) = candidate.as_object() else {
        return false;
    };
    fields.contains_key("route")
        && ["route", "effort", "organization"].iter().all(|key| {
            match (
                fields.get(*key),
                schema["properties"][key]["enum"].as_array(),
            ) {
                (Some(value), Some(allowed)) => allowed.contains(value),
                _ => true,
            }
        })
}

/// Human dialogue is always direct EXEC, even when a separate closed-choice
/// analysis is configured. Acquisition of a reply gate for AI peers belongs
/// to that profile and must never accidentally be inherited here.
pub fn human_conversation_trace(language: &str, work_analysis: Value, cost: f64) -> Value {
    json!({
        "contact_infos":[], "decision_inference":null, "prompt":"", "system_prompt":"",
        "messages":[], "execution_time":0.0, "cost":cost, "tools_used":[], "success":true,
        "decision":{
            "route":"EXEC", "effort":"standard", "language":language, "organization":"direct",
            "reasoning":"Human conversation; direct execution without dispatcher inference.",
            "clarification_questions":[],
        },
        "driver_code":"internal", "allowed_routes":["EXEC"],
        "policy_notes":[
            "Conversation profile: direct standard execution only; planner disabled",
            "Human sender: dispatcher inference not needed",
        ],
        "pipeline_policy":{"use_planner":false}, "conversation_route_directive":null,
        "work_analysis":work_analysis,
    })
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let dispatch: Dispatch =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid Rust dispatcher request")?;
    structured::run(
        input,
        output,
        &dispatch.request,
        |candidate| allowed(&dispatch.schema, candidate),
        |result| {
            result
                .as_object()
                .map(|_| ())
                .ok_or("Expected a normalized decision object.")
        },
        "Return a decision with an allowed route and values matching the dispatch schema.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompted_reply_cannot_select_a_task_only_route() {
        let mut input = Vec::new();
        for frame in [
            json!({"schema":{"properties":{"route":{"enum":["EXEC","END"]}}},
                   "mode":"prompted","request_limit":1,"output_retries":0}),
            json!({"kind":"response","text":"Decision:\n```JSON\n{\"route\":\"PLAN\"}\n```","calls":[]}),
        ] {
            galaris_runtime_protocol::send(&mut input, frame).unwrap();
        }
        let mut output = Vec::new();
        run(&mut input.as_slice(), &mut output).unwrap();
        assert_eq!(output, b"{\"kind\":\"infer\"}\n{\"kind\":\"exhausted\"}\n");
    }
}
