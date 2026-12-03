//! Dispatcher policy for model-generated decisions.

use std::io::{BufRead, Write};

use galaris_llm::structured;
use galaris_runtime_protocol::receive;
use serde::Deserialize;
use serde_json::Value;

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
    use serde_json::json;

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
