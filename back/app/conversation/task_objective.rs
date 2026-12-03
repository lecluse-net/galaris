use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use galaris_llm::responses::{collect_items, exact_call};
use galaris_runtime_protocol::{receive, send};

const TOOL: &str = "task_objective";
const REQUEST_LIMIT: usize = 3;
const INVALID_FIELDS: &str =
    "Return a nonempty label, valid Task HTML and write targets matching the schema.";
const UNKNOWN_REFERENCES: &str =
    "The objective contains a URI absent from the supplied context. Use the exact supplied URIs.";
const MISSING_EVIDENCE: &str = "A write target lacks exact evidence. Copy the current request verbatim, include the exact target in the objective, and quote the context identifying it.";

#[derive(Deserialize)]
struct Request {
    prompt: String,
    instructions: String,
    schema: Value,
    source_request: String,
    target_context: String,
    allowed_references: BTreeSet<String>,
    target_references: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Candidate {
    output: TaskFields,
    objective_refs: BTreeSet<String>,
    decoded_objective_refs: BTreeSet<String>,
    binding_refs: Vec<BTreeSet<String>>,
}

#[derive(Deserialize, Serialize)]
struct TaskFields {
    label: String,
    objective: String,
    write_targets: Vec<WriteTarget>,
}

#[derive(Deserialize, Serialize)]
struct WriteTarget {
    target: String,
    request_quote: String,
    context_quote: String,
}

impl Candidate {
    fn validate(mut self, request: &Request) -> Result<TaskFields, &'static str> {
        if !self
            .decoded_objective_refs
            .is_subset(&request.allowed_references)
        {
            return Err(UNKNOWN_REFERENCES);
        }
        if self.binding_refs.len() != self.output.write_targets.len() {
            return Err(MISSING_EVIDENCE);
        }
        for (binding, references) in self.output.write_targets.iter_mut().zip(self.binding_refs) {
            if !request.target_references.contains(&binding.target)
                || !self.objective_refs.contains(&binding.target)
                || !request.source_request.contains(&binding.request_quote)
                || !references.contains(&binding.target)
            {
                return Err(MISSING_EVIDENCE);
            }
            if !request.target_context.contains(&binding.context_quote) {
                binding.context_quote.clone_from(&binding.target);
            }
        }
        Ok(self.output)
    }
}

fn inspect(
    input: &mut impl BufRead,
    output: &mut impl Write,
    request: &Request,
    arguments: &str,
) -> Result<Result<TaskFields, &'static str>, &'static str> {
    let arguments: Value = match serde_json::from_str(arguments) {
        Ok(Value::Object(fields)) => Value::Object(fields),
        _ => return Ok(Err(INVALID_FIELDS)),
    };
    send(output, json!({"kind":"validate","output":arguments}))?;
    let projection = receive(input)?;
    match projection["kind"].as_str() {
        Some("invalid") => Ok(Err(INVALID_FIELDS)),
        Some("candidate") => {
            let candidate: Candidate = serde_json::from_value(projection)
                .map_err(|_| "invalid Task objective evidence projection")?;
            Ok(candidate.validate(request))
        }
        _ => Err("unexpected Task objective validation frame"),
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid Task objective request")?;
    let mut history = vec![json!({"role":"user","content":request.prompt})];
    for _ in 0..REQUEST_LIMIT {
        send(
            output,
            json!({"kind":"infer","body":{
                "input":history, "instructions":request.instructions, "stream":true, "store":false,
                "temperature":0.0, "parallel_tool_calls":false,
                "tools":[{"type":"function","name":TOOL,
                    "description":"Return the Task label, HTML context supplement and evidenced write targets.",
                    "parameters":request.schema}],
                "tool_choice":{"type":"function","name":TOOL}
            }}),
        )?;
        let items = collect_items(input, output)?;
        let (call_id, arguments) = exact_call(&items, TOOL)?;
        match inspect(input, output, &request, arguments)? {
            Ok(fields) => return send(output, json!({"kind":"complete","output":fields})),
            Err(error) => {
                let correction =
                    json!({"type":"function_call_output","call_id":call_id,"output":error});
                history.extend(items);
                history.push(correction);
            }
        }
    }
    send(output, json!({"kind":"exhausted"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_references_do_not_grant_write_scope() {
        let target = "document://sample";
        let source = "Continue the report.";
        let mut request = Request {
            prompt: String::new(),
            instructions: String::new(),
            schema: Value::Null,
            source_request: source.to_owned(),
            target_context: target.to_owned(),
            allowed_references: BTreeSet::from([target.to_owned()]),
            target_references: BTreeSet::new(),
        };
        let candidate = || {
            serde_json::from_value::<Candidate>(json!({
                "output": {"label":"Report", "objective":"<p>Update document://sample.</p>",
                    "write_targets":[{"target":target,"request_quote":source,
                        "context_quote":"The report used document://sample."}]},
                "decoded_objective_refs":[target],"objective_refs":[target],"binding_refs":[[target]],
            })).unwrap()
        };

        assert_eq!(candidate().validate(&request).err(), Some(MISSING_EVIDENCE));
        request.target_references.insert(target.to_owned());
        let valid = candidate().validate(&request).unwrap();
        assert_eq!(valid.write_targets[0].context_quote, target);
    }
}
