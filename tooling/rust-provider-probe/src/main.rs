use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::io::{self, BufRead};

use futures::StreamExt;
use rig_core::completion::{CompletionRequest, Effort, FinishReason, ToolDefinition};
use rig_core::driver::{Model, Transport};
use rig_core::http_client::{DynHttpClient, HeaderMap, StatusCode};
use rig_core::message::{Message, StopReason, ToolCall, ToolChoice, ToolName};
use rig_core::providers::chatgpt;
use rig_core::providers::openai::wire::{DEEPSEEK, OpenAIConfig};
use rig_core::test_utils::{MockHttpResponse, SequencedHttpClient};
use rig_core::wire::Wire;
use rig_core::{ProviderError, ProviderResponseError};
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Reference {
    provider: String,
    model: String,
    scenario: Scenario,
    prompt: String,
    requests: Vec<Value>,
    responses: Vec<ScriptedResponse>,
    result: Value,
    error: Option<Value>,
}

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Scenario {
    Corrected,
    RateLimited,
    Refused,
    Truncated,
}

#[derive(Deserialize)]
struct ScriptedResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

impl ScriptedResponse {
    fn into_mock(self) -> Result<MockHttpResponse, Box<dyn Error>> {
        let status = StatusCode::from_u16(self.status)?;
        if !status.is_success() {
            return Ok(MockHttpResponse::ErrorResponseWithHeaders(
                status,
                self.body.into(),
                HeaderMap::try_from(&self.headers)?,
            ));
        }
        let content_type = match self.headers.get("content-type").map(String::as_str) {
            Some("text/event-stream") => "text/event-stream",
            Some("application/json") => "application/json",
            other => return Err(format!("Unsupported test fixture content type: {other:?}").into()),
        };
        Ok(MockHttpResponse::success_typed(self.body, content_type))
    }
}

#[derive(Deserialize, JsonSchema, Serialize)]
struct InferenceReport {
    #[schemars(length(min = 1))]
    conclusion: String,
    resources: Vec<String>,
}

impl InferenceReport {
    fn from_tool_call(call: &ToolCall) -> Result<Self, String> {
        let report: Self = serde_json::from_value(Value::Object(call.function.arguments.clone()))
            .map_err(|error| error.to_string())?;
        if report.conclusion.is_empty() {
            return Err("conclusion must be nonempty".into());
        }
        Ok(report)
    }
}

async fn infer<W>(
    model: Model<W>,
    prompt: &str,
    tool_choice: ToolChoice,
) -> Result<InferenceReport, Box<dyn Error>>
where
    W: Wire<Op = rig_core::operation::Completion>,
    DynHttpClient: Transport<W>,
{
    let output_tool = ToolDefinition::new(
        ToolName::new("final_result")?,
        "A nonempty structured result, including a resource that must survive transport.",
        schema_for!(InferenceReport).to_value(),
    );
    let mut request = CompletionRequest::new(prompt);

    for attempt in 0..2 {
        let mut stream = model.stream(
            request
                .tool(output_tool.clone())
                .tool_choice(tool_choice.clone())
                .reasoning(Effort::High),
        )?;
        while let Some(event) = stream.next().await {
            event?;
        }
        let response = stream.finish().await?;
        if response.finish_reason() == Some(FinishReason::ContentFilter) {
            return Err(ProviderError::ProviderResponse(
                ProviderResponseError::without_status("Provider filtered the output")
                    .with_refusal(true),
            )
            .into());
        }
        if !matches!(response.stop(), StopReason::ToolUse) {
            return Err(format!(
                "Expected a completed output tool call, got {:?}",
                response.stop()
            )
            .into());
        }
        let mut calls = response.tool_calls();
        let call = calls.next().ok_or("Missing structured output tool call")?;
        if call.function.name != output_tool.name || calls.next().is_some() {
            return Err("Expected exactly one call to the declared output tool".into());
        }
        match InferenceReport::from_tool_call(call) {
            Ok(report) => return Ok(report),
            Err(reason) if attempt == 0 => {
                request = CompletionRequest::from(vec![
                    Message::user(prompt),
                    response.message().ok_or("Missing output tool history")?,
                    Message::tool_result(
                        call.id.clone(),
                        call.function.name.clone(),
                        json!({"error": reason}).to_string(),
                    ),
                ]);
            }
            Err(reason) => return Err(format!("Invalid structured output: {reason}").into()),
        }
    }
    unreachable!("the second attempt returns a result or an error")
}

fn describe_error(error: &(dyn Error + 'static)) -> Value {
    let Some(provider_error) = error.downcast_ref::<ProviderError>() else {
        return json!({"kind": "probe", "message": error.to_string()});
    };
    let report = provider_error.report();
    let headers = report
        .provider_response
        .as_ref()
        .and_then(|reply| reply.headers.as_ref());
    let retry_after = headers
        .and_then(|headers| headers.get("retry-after"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let request_id = report.request_id.as_deref().or_else(|| {
        headers
            .and_then(|headers| headers.get("x-request-id"))
            .and_then(|value| value.to_str().ok())
    });
    json!({
        "kind": report.kind,
        "message": report.message,
        "truncated": matches!(provider_error, ProviderError::Truncated),
        "refusal": report.refusal,
        "status": report.http_status,
        "retry_after": retry_after,
        "request_id": request_id,
    })
}

async fn compare(reference: Reference) -> Result<Value, Box<dyn Error>> {
    let responses = reference
        .responses
        .into_iter()
        .map(ScriptedResponse::into_mock)
        .collect::<Result<Vec<_>, _>>()?;
    let transport = SequencedHttpClient::new(responses);
    let candidate = match reference.provider.as_str() {
        "deepseek" => {
            let model = OpenAIConfig::with_key(&DEEPSEEK, "synthetic-key")
                .connect(transport.clone())
                .chat(&reference.model);
            infer(model, &reference.prompt, ToolChoice::Auto).await
        }
        "openai-codex" => {
            let model = OpenAIConfig::with_key(&chatgpt::DIALECT, "synthetic-key")
                .connect(transport.clone())
                .responses(&reference.model);
            infer(model, &reference.prompt, ToolChoice::Required).await
        }
        other => return Err(format!("Unsupported probe route: {other}").into()),
    };
    let captured = transport.requests();
    let requests = captured
        .iter()
        .map(|request| serde_json::from_slice::<Value>(&request.body))
        .collect::<Result<Vec<_>, _>>()?;
    let changed_fields: Vec<_> = reference
        .requests
        .iter()
        .zip(&requests)
        .map(|(python, rust)| {
            let python = python
                .as_object()
                .expect("Python captures JSON request objects");
            let rust = rust.as_object().expect("Rig sends JSON request objects");
            python
                .keys()
                .chain(rust.keys())
                .filter(|key| python.get(*key) != rust.get(*key))
                .collect::<BTreeSet<_>>()
        })
        .collect();
    let (result, error) = match candidate {
        Ok(report) => (serde_json::to_value(report)?, None),
        Err(error) => (Value::Null, Some(describe_error(error.as_ref()))),
    };
    let outcome_matches = match (reference.scenario, error.as_ref(), reference.error.as_ref()) {
        (Scenario::Corrected, None, None) => result == reference.result,
        (Scenario::RateLimited, Some(rust), Some(python)) => {
            let retry_after = python["retry_after"].as_f64();
            rust["status"] == python["status"]
                && rust["request_id"] == python["request_id"]
                && retry_after.is_some()
                && rust["retry_after"].as_f64() == retry_after
        }
        (Scenario::Refused, Some(rust), Some(_)) => rust["refusal"] == true,
        (Scenario::Truncated, Some(rust), Some(_)) => rust["truncated"] == true,
        _ => false,
    };
    Ok(json!({
        "provider": reference.provider,
        "model": reference.model,
        "scenario": reference.scenario,
        "candidate_routes": captured.iter().map(|request| &request.uri).collect::<Vec<_>>(),
        "python_call_count": reference.requests.len(),
        "rust_call_count": requests.len(),
        "outcome_matches": outcome_matches,
        "call_count_matches": requests.len() == reference.requests.len(),
        "changed_request_fields": changed_fields,
        "candidate_error": error,
        "python_error": reference.error,
        "python_requests": reference.requests,
        "rust_requests": requests,
    }))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut cases = Vec::new();
    for line in io::stdin().lock().lines() {
        cases.push(serde_json::from_str(&line?)?);
    }
    let scenarios: BTreeSet<_> = cases
        .iter()
        .map(|case: &Reference| (&case.provider, case.scenario))
        .collect();
    if cases.len() != 8 || scenarios.len() != 8 {
        return Err(
            "Expected four independent Python references for each of the two providers".into(),
        );
    }
    let mut divergences = 0;
    for case in cases {
        let report = compare(case).await?;
        if report["outcome_matches"] != true || report["call_count_matches"] != true {
            divergences += 1;
        }
        println!("{report}");
    }
    if divergences != 0 {
        return Err(format!("Outcome or call-count mismatch in {divergences} cases").into());
    }
    Ok(())
}
