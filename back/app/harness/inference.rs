use std::{collections::HashMap, time::Duration};

use futures_util::StreamExt;
use serde_json::Value;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

use super::contracts::{
    AIMessage, AIResult, AgentEvent, AgentStream, Completion, DriverEvent, InferenceDriver,
    InferenceError, InferenceOrigin, InferenceRequest, Output, StreamMode,
};
use super::decision::{DecisionQuestions, DecisionResult, validate_questions};
use super::structured_output::{ResolvedOutput, StructuredMode};

mod retry;
mod sanitization;

use retry::CompletionFailure;
pub(super) use retry::OutputViolation;
pub(crate) use retry::{PhysicalAgentEvent, PhysicalAgentStream, ValidationRetry};
use sanitization::ResponseSanitizer;

// A terminal event ends generation. A producer which never closes can
// otherwise strand the consumer and its lease after a complete answer.
pub(super) const DRIVER_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct InferenceFacade;

/// A source-owned semantic check on a schema-valid candidate. The callback
/// returns model-safe feedback and does not access the database or provider.
pub(crate) type OutputValidator =
    Box<dyn FnOnce(&Value) -> Result<(), InferenceError> + Send + Sync>;

impl InferenceFacade {
    pub fn validate(request: &InferenceRequest) -> Result<(), InferenceError> {
        validate_request(request).map(|_| ())
    }

    pub fn request_for_driver(
        request: &InferenceRequest,
    ) -> Result<InferenceRequest, InferenceError> {
        let mut prepared = request.clone();
        if let Output::Registered { spec } = &request.output {
            spec.resolve()?.prepare_driver_request(&mut prepared);
        }
        Ok(prepared)
    }

    #[cfg(test)]
    pub fn stream(driver: &dyn InferenceDriver, request: InferenceRequest) -> AgentStream {
        Self::stream_with_cancellation(driver, request, CancellationToken::new())
    }

    pub fn stream_with_cancellation(
        driver: &dyn InferenceDriver,
        request: InferenceRequest,
        cancellation: CancellationToken,
    ) -> AgentStream {
        Box::pin(
            Self::physical_stream(driver, request, cancellation).map(|event| match event {
                PhysicalAgentEvent::Message { message } => AgentEvent::Message { message },
                PhysicalAgentEvent::Result { result, .. } => AgentEvent::Result { result },
            }),
        )
    }

    pub fn physical_stream(
        driver: &dyn InferenceDriver,
        request: InferenceRequest,
        cancellation: CancellationToken,
    ) -> PhysicalAgentStream {
        Self::physical_stream_with_output_validator(driver, request, cancellation, None)
    }

    pub(crate) fn physical_stream_with_output_validator(
        driver: &dyn InferenceDriver,
        request: InferenceRequest,
        cancellation: CancellationToken,
        output_validator: Option<OutputValidator>,
    ) -> PhysicalAgentStream {
        Self::physical_stream_in(
            driver,
            request,
            cancellation,
            output_validator,
            false,
            false,
        )
    }

    /// An admitted external text request treats a provider-confirmed token cap
    /// as a wire result, not a finished task or a validated structured answer.
    /// The caller must attest the server-owned protocol envelope first.
    pub(crate) fn physical_chat_protocol_stream(
        driver: &dyn InferenceDriver,
        request: InferenceRequest,
        cancellation: CancellationToken,
        client_functions: bool,
    ) -> PhysicalAgentStream {
        let standalone = matches!(&request.origin, InferenceOrigin::Standalone);
        let accepts_length = standalone && matches!(&request.output, Output::Text);
        let accepts_proposals = standalone && client_functions
            && matches!(&request.output, Output::Text | Output::Json { .. });
        Self::physical_stream_in(
            driver,
            request,
            cancellation,
            None,
            accepts_length,
            accepts_proposals,
        )
    }

    /// One physical model turn may finish with tool proposals. Only the
    /// scheduler holding a live domain tool catalogue can use this entry.
    pub(crate) fn physical_tool_stream(
        driver: &dyn InferenceDriver,
        request: InferenceRequest,
        cancellation: CancellationToken,
    ) -> PhysicalAgentStream {
        let native_tools = matches!(request.output, Output::Text)
            && !matches!(request.origin, InferenceOrigin::Standalone);
        Self::physical_stream_in(driver, request, cancellation, None, false, native_tools)
    }

    fn physical_stream_in(
        driver: &dyn InferenceDriver,
        mut request: InferenceRequest,
        cancellation: CancellationToken,
        output_validator: Option<OutputValidator>,
        accepts_length: bool,
        accepts_proposals: bool,
    ) -> PhysicalAgentStream {
        let mut result = AIResult::new(&request);
        let validation = validate_request(&request);
        let input = match validation {
            Ok(validation) => {
                if let Some(StructuredValidation::Registered(output)) = &validation.1 {
                    output.prepare_driver_request(&mut request);
                }
                let expects_tool_output = matches!(&request.output, Output::ToolJson { .. });
                (validation, expects_tool_output, driver.stream(request))
            }
            Err(error) => {
                result.fail(error);
                return Box::pin(futures_util::stream::once(async {
                    PhysicalAgentEvent::Result {
                        result: Box::new(result),
                        retry: None,
                    }
                }));
            }
        };
        Box::pin(async_stream::stream! {
            let ((timeout, validator), expects_tool_output, mut driver_events) = input;
            let started = Instant::now();
            let deadline = timeout.and_then(|duration| started.checked_add(duration));
            let mut messages = HashMap::new();
            let mut sanitizer = ResponseSanitizer::default();
            let outcome = loop {
                let event = tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => break Err(InferenceError::Cancelled.into()),
                    event = async {
                        match deadline {
                            Some(at) => timeout_at(at, driver_events.next()).await,
                            None => Ok(driver_events.next().await),
                        }
                    } => event,
                };
                match event {
                    // Parsed output is public only after the terminal check.
                    // In particular, keep rejected candidates and reasoning
                    // out of the committed message or call-event stream.
                    Ok(Some(Ok(DriverEvent::Message(mut message)))) if validator.is_some()
                        && accepts_proposals && message.tool_arguments.is_some() => {
                        // Keep client proposals private until the worker checks
                        // each call against the offered functions and schemas.
                        if let Err(error) = accumulate(&mut result, &mut messages, &mut message, None) {
                            break Err(error.into());
                        }
                    }
                    Ok(Some(Ok(DriverEvent::Message(_)))) if validator.is_some() => {}
                    Ok(Some(Ok(DriverEvent::Message(mut message)))) => {
                        match accumulate(&mut result, &mut messages, &mut message, Some(&mut sanitizer)) {
                            Ok(true) => yield PhysicalAgentEvent::Message { message },
                            Ok(false) => {}
                            Err(error) => break Err(error.into()),
                        }
                    }
                    Ok(Some(Ok(DriverEvent::Completed(completion)))) => {
                        // The attempt may already be billable even if its tail is invalid.
                        result.usage = completion.usage;
                        if let Some(reason) = &completion.finish_reason {
                            result.metadata.insert(
                                "finish_reason".into(), Value::String(reason.clone()),
                            );
                        }
                        let close_deadline = Instant::now() + DRIVER_CLOSE_TIMEOUT;
                        let tail = tokio::select! {
                            biased;
                            _ = cancellation.cancelled() => break Err(InferenceError::Cancelled.into()),
                            event = timeout_at(deadline.map_or(close_deadline, |at| at.min(close_deadline)), driver_events.next()) => event,
                        };
                        let tail = match tail {
                            Ok(event) => event,
                            Err(_) if deadline.is_some_and(|at| at <= close_deadline) => {
                                break Err(InferenceError::Deadline.into());
                            }
                            Err(_) => {
                                tracing::warn!("Driver did not close after completion");
                                None
                            }
                        };
                        break match tail {
                            None if accepts_proposals
                                && (validator.is_none() || completion.text.is_empty())
                                && matches!(completion.finish_reason.as_deref(), Some("tool_calls"))
                                && result.messages.iter().any(|message| message.tool_arguments.is_some()) => {
                                    if accepts_length { result.result = completion.text; }
                                    Ok(())
                                },
                            None => apply_completion(
                                &mut result, completion, validator.as_ref(), expects_tool_output,
                                output_validator, accepts_length,
                            ),
                            Some(Err(error)) => Err(error.into()),
                            Some(Ok(_)) => Err(InferenceError::Protocol(
                                "The driver emitted an event after its terminal result.",
                            ).into()),
                        }
                    }
                    Ok(Some(Err(error))) => break Err(error.into()),
                    Ok(None) => break Err(InferenceError::Protocol("The driver closed without a terminal result.").into()),
                    Err(_) => break Err(InferenceError::Deadline.into()),
                }
            };
            // Drop the owned adapter before publication, including on failure or cancellation.
            drop(driver_events);
            // Some drivers close the turn without sending a final block snapshot.
            for message in sanitizer.finish(&mut result.messages) {
                yield PhysicalAgentEvent::Message { message };
            }
            if validator.is_none() {
                ResponseSanitizer::answer(&mut result.result);
            }
            let retry = match outcome {
                Ok(()) => None,
                Err(failure) => {
                    result.fail(failure.error);
                    failure.retry
                }
            };
            result.execution_time = started.elapsed().as_secs_f64();
            yield PhysicalAgentEvent::Result { result: Box::new(result), retry };
        })
    }

    #[cfg(test)]
    pub async fn run(driver: &dyn InferenceDriver, request: InferenceRequest) -> AIResult {
        let mut fallback = AIResult::new(&request);
        let mut events = Self::stream(driver, request);
        while let Some(event) = events.next().await {
            if let AgentEvent::Result { result } = event {
                return *result;
            }
        }
        fallback.fail(InferenceError::Protocol(
            "The inference closed without a terminal result.",
        ));
        fallback
    }
}

fn validate_request(
    request: &InferenceRequest,
) -> Result<(Option<Duration>, Option<StructuredValidation>), InferenceError> {
    if request.llm_id <= 0
        || request.run_id.is_nil()
        || request.purpose.trim().is_empty()
        || request.purpose.chars().count() > 120
    {
        return Err(InferenceError::InvalidRequest(
            "An inference requires a run, model and purpose.",
        ));
    }
    let parameters = &request.parameters;
    if parameters
        .temperature
        .is_some_and(|value| !value.is_finite())
        || parameters
            .top_p
            .is_some_and(|value| !value.is_finite())
        || parameters.max_output_tokens == Some(0)
    {
        return Err(InferenceError::InvalidRequest(
            "Invalid model sampling parameters.",
        ));
    }
    let timeout = request.deadline_seconds.map(|seconds| {
        let invalid = InferenceError::InvalidRequest("Invalid inference deadline.");
        let duration = Duration::try_from_secs_f64(seconds).map_err(|_| invalid)?;
        if duration.is_zero() || Instant::now().checked_add(duration).is_none() {
            return Err(invalid);
        }
        Ok(duration)
    }).transpose()?;
    let validator = match &request.output {
        Output::Text => None,
        Output::Registered { spec } => Some(StructuredValidation::Registered(spec.resolve()?)),
        Output::Decision { questions } => {
            validate_questions(questions)
                .map_err(|_| InferenceError::InvalidRequest("Invalid decision questions."))?;
            Some(StructuredValidation::Decision(questions.clone()))
        }
        Output::Json { name, schema } | Output::ToolJson { name, schema } => {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                || !schema.is_object()
            {
                return Err(InferenceError::InvalidRequest(
                    "Invalid structured output definition.",
                ));
            }
            let validator = jsonschema::validator_for(schema).map_err(|_| {
                InferenceError::InvalidRequest("Invalid or unresolved JSON output schema.")
            })?;
            Some(StructuredValidation::Schema(validator))
        }
    };
    Ok((timeout, validator))
}

enum StructuredValidation {
    Schema(jsonschema::Validator),
    Registered(ResolvedOutput),
    Decision(DecisionQuestions),
}

impl StructuredValidation {
    fn validate(&self, output: Value) -> Result<Value, OutputViolation> {
        match self {
            Self::Schema(validator) => {
                if validator.is_valid(&output) {
                    Ok(output)
                } else {
                    Err(OutputViolation::schema(validator, &output))
                }
            }
            Self::Registered(contract) => contract.validate_with_feedback(output),
            Self::Decision(questions) => {
                let invalid = |_| InferenceError::InvalidOutput("Invalid decision response.");
                let decision: DecisionResult = serde_json::from_value(output).map_err(invalid)?;
                decision
                    .validate(questions)
                    .map_err(|_| InferenceError::InvalidOutput("Invalid decision answer."))?;
                Ok(serde_json::to_value(decision).map_err(invalid)?)
            }
        }
    }

    fn parse(&self, text: &str) -> Result<Value, InferenceError> {
        let text = match self {
            Self::Registered(output) if output.mode() == StructuredMode::Prompted => {
                strip_json_fence(text)
            }
            _ => text,
        };
        serde_json::from_str(text)
            .map_err(|_| InferenceError::InvalidOutput("The result is not valid JSON."))
    }
}

fn strip_json_fence(text: &str) -> &str {
    let text = text.trim().trim_start_matches('\u{feff}').trim_start();
    if text.starts_with('{') {
        return text;
    }
    let Some((_, fenced)) = text.split_once("```") else {
        return text;
    };
    let Some((language, body)) = fenced.split_once('\n') else {
        return text;
    };
    if !language
        .trim()
        .chars()
        .all(|c| c == '_' || c.is_alphanumeric())
    {
        return text;
    }
    let body = body.trim();
    if !body.starts_with('{') {
        return text;
    }
    // A heading or indentation is harmless. Never select one of several
    // competing answers by position. Backticks inside JSON strings are data.
    for (offset, _) in body.match_indices("```") {
        let candidate = body[..offset].trim_end();
        if candidate.ends_with('}') {
            return if body[offset + 3..].contains("```") {
                text
            } else {
                candidate
            };
        }
    }
    body
}

fn accumulate(
    result: &mut AIResult,
    positions: &mut HashMap<String, usize>,
    message: &mut AIMessage,
    sanitizer: Option<&mut ResponseSanitizer>,
) -> Result<bool, InferenceError> {
    if let Some(&position) = message.stream_id.as_ref().and_then(|id| positions.get(id)) {
        let previous = &mut result.messages[position];
        if previous.message_type != message.message_type
            || previous.tool_name != message.tool_name
            || previous.tool_call_external_id != message.tool_call_external_id
            || previous.stream_complete == Some(true)
        {
            return Err(InferenceError::Protocol(
                "The driver reused a completed stream or changed its identity.",
            ));
        }
        let publish = sanitizer.is_none_or(|s| s.push(position, Some(previous), message));
        match message.stream_mode {
            StreamMode::Delta => previous.content.push_str(&message.content),
            StreamMode::Snapshot => previous.content.clone_from(&message.content),
        }
        if message.stream_complete.is_some() {
            previous.stream_complete = message.stream_complete;
        }
        if message.tool_arguments.is_some() {
            previous.tool_arguments.clone_from(&message.tool_arguments);
        }
        if message.tool_result.is_some() {
            previous.tool_result.clone_from(&message.tool_result);
        }
        previous.success = message.success;
        record_tool_receipt(result, message);
        return Ok(publish);
    }
    if !message.visible() {
        return Ok(false);
    }
    let publish = sanitizer.is_none_or(|s| s.push(result.messages.len(), None, message));
    if let Some(id) = &message.stream_id {
        positions.insert(id.clone(), result.messages.len());
    }
    record_tool_receipt(result, message);
    let mut snapshot = message.clone();
    snapshot.stream_mode = StreamMode::Snapshot;
    result.messages.push(snapshot);
    Ok(publish)
}

fn record_tool_receipt(result: &mut AIResult, message: &AIMessage) {
    if let Some(name) = &message.tool_name
        && name != "thinking"
        && message.tool_result.is_some()
        && !result.tools_used.contains(name)
    {
        result.tools_used.push(name.clone());
    }
}

fn apply_completion(
    result: &mut AIResult,
    completion: Completion,
    validator: Option<&StructuredValidation>,
    expects_tool_output: bool,
    output_validator: Option<OutputValidator>,
    accepts_length: bool,
) -> Result<(), CompletionFailure> {
    let retry = |violation: OutputViolation| {
        if matches!(validator, Some(StructuredValidation::Decision(_))) {
            return CompletionFailure::from(violation.error);
        }
        CompletionFailure::validation(
            violation,
            &completion.text,
            completion.output_retry_assistant.as_deref(),
        )
    };
    if let Some(reason) = completion.finish_reason.as_deref() {
        let terminal_tool = matches!(reason, "tool_calls" | "function_call" | "tool_use")
            && expects_tool_output
            && (completion.structured_output.is_some()
                || completion.output_retry_assistant.is_some());
        let incomplete = !terminal_tool
            && matches!(
                reason,
                "length"
                    | "max_tokens"
                    | "max_output_tokens"
                    | "model_context_window_exceeded"
                    | "content_filter"
                    | "refusal"
                    | "tool_calls"
                    | "function_call"
                    | "tool_use"
                    | "pause_turn"
                    | "error"
                    | "failed"
                    | "cancelled"
                    | "incomplete"
            );
        if incomplete && !(accepts_length && reason == "length") {
            return Err(InferenceError::InvalidOutput(
                "The provider did not return a usable final result.",
            )
            .into());
        }
    }
    if let Some(validator) = validator {
        let output = match completion.structured_output {
            Some(output) => output,
            None if expects_tool_output => {
                return Err(retry(
                    InferenceError::InvalidOutput(
                        "The provider did not return the structured output tool.",
                    )
                    .into(),
                ));
            }
            None => validator
                .parse(&completion.text)
                .map_err(|error| retry(error.into()))?,
        };
        let output = validator.validate(output).map_err(retry)?;
        if let Some(validate_output) = output_validator {
            validate_output(&output).map_err(|error| retry(error.into()))?;
        }
        result.result = output.to_string();
        result.structured_output = Some(output);
        if let StructuredValidation::Registered(contract) = validator {
            result.metadata.insert(
                "output_contract".to_owned(),
                Value::String(contract.key().to_owned()),
            );
        }
    } else {
        result.result = completion.text;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::app::harness::contracts::{
        DriverStream, InferenceOrigin, ModelParameters, PromptMessage, PromptRole, Usage,
    };

    struct ScriptedDriver(Mutex<Option<Vec<Result<DriverEvent, InferenceError>>>>);

    impl InferenceDriver for ScriptedDriver {
        fn stream(&self, _: InferenceRequest) -> DriverStream {
            Box::pin(futures_util::stream::iter(
                self.0.lock().unwrap().take().unwrap(),
            ))
        }
    }

    fn request(origin: InferenceOrigin) -> InferenceRequest {
        InferenceRequest {
            run_id: Uuid::new_v4(),
            llm_id: 1,
            origin,
            prompt: "Réponds au message.".into(),
            system_prompt: "Instruction synthétique.".into(),
            history: vec![PromptMessage {
                role: PromptRole::User,
                content: "Bonjour".into(),
            }],
            parameters: ModelParameters::default(),
            output: Output::Text,
            purpose: "synthetic_test".into(),
            deadline_seconds: None,
        }
    }

    #[tokio::test]
    async fn specialized_decisions_use_the_same_terminal_contract() {
        for (choice, expected_success) in [("go", true), ("other", false)] {
            let mut request = request(InferenceOrigin::Standalone);
            request.output = Output::Decision {
                questions: serde_json::from_value(json!({
                    "route": {"type":"choice", "instructions":"Choose a route", "criteria":{"go":"Proceed"}}
                }))
                .unwrap(),
            };
            let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
                Completion {
                    structured_output: Some(json!({
                        "model":"synthetic-decision",
                        "answers":{"route":{"type":"choice","choice":choice}}
                    })),
                    ..Completion::default()
                },
            ))])));
            let events =
                InferenceFacade::physical_stream(&driver, request, CancellationToken::new())
                    .collect::<Vec<_>>()
                    .await;
            let [
                PhysicalAgentEvent::Result {
                    result,
                    retry: None,
                },
            ] = events.as_slice()
            else {
                panic!("expected one terminal decision result");
            };
            assert_eq!(result.success, expected_success);
            if expected_success {
                assert_eq!(
                    result.structured_output.as_ref().unwrap()["answers"]["route"]["choice"],
                    "go"
                );
            } else {
                assert!(result.structured_output.is_none());
            }
        }
    }

    #[tokio::test]
    async fn all_origins_fold_the_same_stream_and_keep_the_final_answer() {
        let id = Uuid::new_v4();
        let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
        let link = format!("{}/files?uri=file%3A%2F%2F{id}", host.trim_end_matches('/'));
        for origin in [
            InferenceOrigin::Standalone,
            InferenceOrigin::Work {
                work_id: id,
                attempt_id: id,
            },
            InferenceOrigin::Conversation { round_id: id },
            InferenceOrigin::Deep {
                session_id: id,
                submission_id: id,
            },
        ] {
            let driver = ScriptedDriver(Mutex::new(Some(vec![
                Ok(DriverEvent::Message(AIMessage::text(
                    format!("Draft [file]({}", &link[..3]),
                    "1",
                ))),
                Ok(DriverEvent::Message(AIMessage::text(
                    format!("{})", &link[3..]),
                    "1",
                ))),
                Ok(DriverEvent::Completed(Completion {
                    text: format!("Final answer: {link}"),
                    usage: Usage {
                        input_tokens: 11,
                        output_tokens: 4,
                        requests: 1,
                        ..Usage::default()
                    },
                    ..Completion::default()
                })),
            ])));
            let events = InferenceFacade::stream(&driver, request(origin))
                .collect::<Vec<_>>()
                .await;
            let [
                AgentEvent::Message { message: first },
                AgentEvent::Message { message: second },
                AgentEvent::Result { result },
            ] = events.as_slice()
            else {
                panic!("expected two fragments and one result")
            };
            assert_eq!(first.content, "Draft [file](");
            assert_eq!(second.content, format!("file://{id})"));
            assert_eq!(
                result.messages[0].content,
                format!("Draft [file](file://{id})")
            );
            assert_eq!(result.result, format!("Final answer: file://{id}"));
            assert_eq!(result.usage.requests, 1);
        }
    }

    #[tokio::test]
    async fn text_streams_keep_independent_tails_and_replace_them_on_snapshot() {
        let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
        let host = host.trim_end_matches('/');
        let id = Uuid::new_v4();
        let file = format!("{host}/files?uri=file%3A%2F%2F{id}");
        let work = format!("{host}/work?work_id={id}");
        let mut snapshot = AIMessage::text(format!("Revised: {work}"), "b");
        snapshot.stream_mode = StreamMode::Snapshot;
        snapshot.stream_complete = Some(true);
        let mut tool = AIMessage::thinking(file.clone(), "tool");
        tool.tool_name = Some("lookup".into());
        tool.tool_arguments = Some(serde_json::Map::from_iter([("input".into(), json!(file))]));
        let driver = ScriptedDriver(Mutex::new(Some(vec![
            Ok(DriverEvent::Message(AIMessage::text(file.clone(), "a"))),
            Ok(DriverEvent::Message(AIMessage::text(
                format!("Draft: {file}"),
                "b",
            ))),
            Ok(DriverEvent::Message(tool)),
            Ok(DriverEvent::Message(snapshot)),
            Ok(terminal_candidate()),
        ])));
        let events = InferenceFacade::physical_tool_stream(
            &driver,
            request(InferenceOrigin::Work {
                work_id: id,
                attempt_id: Uuid::new_v4(),
            }),
            CancellationToken::new(),
        )
        .collect::<Vec<_>>()
        .await;
        let Some((PhysicalAgentEvent::Result { result, .. }, live)) = events.split_last() else {
            panic!("expected a terminal result");
        };
        assert!(result.success);
        let mut text = HashMap::<&str, String>::new();
        for event in live {
            let PhysicalAgentEvent::Message { message } = event else {
                panic!("unexpected early result");
            };
            if message.tool_name.is_none() {
                assert!(!message.content.contains(host));
                let block = text
                    .entry(message.stream_id.as_deref().unwrap())
                    .or_default();
                if message.stream_mode == StreamMode::Snapshot {
                    block.clear();
                }
                block.push_str(&message.content);
            }
        }
        assert_eq!(text["a"], format!("file://{id}"));
        assert_eq!(text["b"], format!("Revised: galaris://work/{id}"));
        assert_eq!(result.messages[0].content, text["a"]);
        assert_eq!(result.messages[1].content, text["b"]);
        assert_eq!(result.messages[1].stream_complete, Some(true));
        assert_eq!(result.messages[2].content, file);
        assert_eq!(
            result.messages[2].tool_arguments.as_ref().unwrap()["input"],
            file
        );
    }

    #[tokio::test]
    async fn json_schema_is_checked_locally_after_the_provider_finishes() {
        let mut request = request(InferenceOrigin::Standalone);
        request.output = Output::Json {
            name: "summary".into(),
            schema: json!({"type":"object","properties":{"summary":{"type":"string","minLength":3}},
                            "required":["summary"],"additionalProperties":false}),
        };
        let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
            Completion {
                text: r#"{"summary":"x"}"#.into(),
                usage: Usage {
                    requests: 1,
                    ..Usage::default()
                },
                ..Completion::default()
            },
        ))])));
        let result = InferenceFacade::run(&driver, request.clone()).await;
        assert!(!result.success);
        assert!(result.structured_output.is_none());
        assert_eq!(result.usage.requests, 1);

        let data = json!({"summary":"http://localhost:8484/files?uri=file%3A%2F%2F9df04528-15c7-41c5-9415-657437ba65f4"});
        let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
            Completion {
                text: data.to_string(),
                ..Completion::default()
            },
        ))])));
        let result = InferenceFacade::run(&driver, request).await;
        assert!(result.success);
        assert_eq!(result.result, data.to_string());
        assert_eq!(result.structured_output, Some(data));
    }

    #[tokio::test]
    async fn truncated_stream_preserves_fragments_and_emits_failed_result() {
        let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Message(
            AIMessage::text("Partiel".into(), "1"),
        ))])));
        let result = InferenceFacade::run(&driver, request(InferenceOrigin::Standalone)).await;
        assert!(!result.success);
        assert_eq!(result.messages[0].content, "Partiel");
        assert!(result.result.is_empty());
    }

    fn terminal_candidate() -> DriverEvent {
        DriverEvent::Completed(Completion {
            text: "Final candidate".into(),
            usage: Usage {
                input_tokens: 7,
                output_tokens: 4,
                requests: 1,
                ..Usage::default()
            },
            finish_reason: Some("stop".into()),
            ..Completion::default()
        })
    }

    #[tokio::test]
    async fn malformed_tail_keeps_first_completion_usage_but_never_publishes_success() {
        let protocol =
            InferenceError::Protocol("The driver emitted an event after its terminal result.");
        let transport = InferenceError::Unavailable("Synthetic transport failure during cleanup.");
        for (tail, expected) in [
            (Ok(terminal_candidate()), protocol),
            (
                Ok(DriverEvent::Message(AIMessage::text("Late".into(), "2"))),
                protocol,
            ),
            (Err(transport), transport),
        ] {
            let driver = ScriptedDriver(Mutex::new(Some(vec![
                Ok(DriverEvent::Message(AIMessage::text("Partial".into(), "1"))),
                Ok(terminal_candidate()),
                tail,
            ])));
            let events = InferenceFacade::physical_stream(
                &driver,
                request(InferenceOrigin::Standalone),
                CancellationToken::new(),
            )
            .collect::<Vec<_>>()
            .await;
            let [
                PhysicalAgentEvent::Message { message },
                PhysicalAgentEvent::Result {
                    result,
                    retry: None,
                },
            ] = events.as_slice()
            else {
                panic!("expected one fragment and one failed result without a retry");
            };
            assert_eq!(message.content, "Partial");
            assert!(!result.success);
            assert_eq!(result.metadata["error"], expected.to_string());
            assert_eq!(result.metadata["finish_reason"], "stop");
            assert_eq!(result.usage.input_tokens, 7);
            assert_eq!(result.usage.output_tokens, 4);
            assert_eq!(result.usage.requests, 1);
            assert!(result.result.is_empty());
        }
    }

    struct PendingAfterCompletion;

    impl InferenceDriver for PendingAfterCompletion {
        fn stream(&self, _: InferenceRequest) -> DriverStream {
            Box::pin(
                futures_util::stream::iter([Ok(terminal_candidate())])
                    .chain(futures_util::stream::pending()),
            )
        }
    }

    #[tokio::test]
    async fn cancellation_and_deadline_still_apply_while_waiting_for_driver_eof() {
        for cancel in [true, false] {
            let cancellation = CancellationToken::new();
            let mut input = request(InferenceOrigin::Standalone);
            if !cancel {
                input.deadline_seconds = Some(0.5);
            }
            let mut events = InferenceFacade::stream_with_cancellation(
                &PendingAfterCompletion,
                input,
                cancellation.clone(),
            );
            if cancel {
                assert!(futures_util::poll!(events.next()).is_pending());
                cancellation.cancel();
            }
            let Some(AgentEvent::Result { result }) = events.next().await else {
                panic!("expected failed terminal while the driver never closed");
            };
            assert!(!result.success);
            let expected = if cancel {
                InferenceError::Cancelled
            } else {
                InferenceError::Deadline
            };
            assert_eq!(result.metadata["error"], expected.to_string());
            assert_eq!(result.usage.requests, 1);
            assert!(events.next().await.is_none());
        }
    }

    #[test]
    fn provider_decides_sampling_and_can_receive_a_media_only_turn() {
        let mut input = request(InferenceOrigin::Standalone);
        input.prompt.clear();
        input.parameters.temperature = Some(2.5);
        assert!(validate_request(&input).is_ok());
        input.parameters.temperature = Some(f64::NAN);
        assert!(validate_request(&input).is_err());
    }

    #[test]
    fn inference_keeps_an_absent_or_distant_deadline() {
        let mut input = request(InferenceOrigin::Standalone);
        assert!(validate_request(&input).unwrap().0.is_none());
        input.deadline_seconds = Some(31_536_000_000.0);
        assert_eq!(
            validate_request(&input).unwrap().0,
            Some(Duration::from_secs(31_536_000_000))
        );
        for seconds in [0.0, f64::INFINITY, f64::NAN, -1.0] {
            input.deadline_seconds = Some(seconds);
            assert!(validate_request(&input).is_err());
        }
    }

    #[tokio::test]
    async fn stalled_close_releases_the_driver_and_keeps_a_completed_answer() {
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            InferenceFacade::run(
                &PendingAfterCompletion,
                request(InferenceOrigin::Standalone),
            ),
        )
        .await
        .expect("a stalled tail must release the driver");
        assert!(result.success);
        assert_eq!(result.result, "Final candidate");
        assert_eq!(result.usage.requests, 1);
    }

    #[tokio::test]
    async fn cancellation_keeps_fragments_and_finishes_a_nonresponsive_provider() {
        struct HangingDriver;
        impl InferenceDriver for HangingDriver {
            fn stream(&self, _: InferenceRequest) -> DriverStream {
                let first = Ok(DriverEvent::Message(AIMessage::text("Partiel".into(), "1")));
                Box::pin(futures_util::stream::iter([first]).chain(futures_util::stream::pending()))
            }
        }

        let cancellation = CancellationToken::new();
        let mut events = InferenceFacade::stream_with_cancellation(
            &HangingDriver,
            request(InferenceOrigin::Standalone),
            cancellation.clone(),
        );
        assert!(matches!(
            events.next().await,
            Some(AgentEvent::Message { .. })
        ));
        cancellation.cancel();
        let Some(AgentEvent::Result { result }) = events.next().await else {
            panic!("expected terminal after cancellation");
        };
        assert!(!result.success);
        assert_eq!(result.messages[0].content, "Partiel");
        assert_eq!(
            result.metadata["error"],
            InferenceError::Cancelled.to_string()
        );
        assert!(events.next().await.is_none());
    }

    #[tokio::test]
    async fn only_external_chat_text_accepts_a_confirmed_token_limit() {
        for (chat, structured, reason, late, success) in [
            (false, false, "length", false, false),
            (true, false, "length", false, true),
            (true, true, "length", false, false),
            (true, false, "length", true, false),
            (true, false, "refusal", false, false),
        ] {
            let mut request = request(InferenceOrigin::Standalone);
            if structured {
                request.output = Output::Json {
                    name: "result".into(),
                    schema: json!({"type":"object"}),
                };
            }
            let mut events = vec![
                Ok(DriverEvent::Message(AIMessage::text(
                    "Texte limité".into(),
                    "text",
                ))),
                Ok(DriverEvent::Completed(Completion {
                    text: "Texte limité".into(),
                    finish_reason: Some(reason.into()),
                    usage: Usage {
                        input_tokens: 12,
                        output_tokens: 5,
                        ..Usage::default()
                    },
                    ..Completion::default()
                })),
            ];
            if late {
                events.push(Ok(DriverEvent::Message(AIMessage::text(
                    "Tardif".into(),
                    "late",
                ))));
            }
            let driver = ScriptedDriver(Mutex::new(Some(events)));
            let cancellation = CancellationToken::new();
            let mut stream = if chat {
                InferenceFacade::physical_chat_protocol_stream(
                    &driver,
                    request,
                    cancellation,
                    false,
                )
            } else {
                InferenceFacade::physical_stream(&driver, request, cancellation)
            };
            loop {
                let event = stream
                    .next()
                    .await
                    .expect("inference must emit one terminal result");
                if let PhysicalAgentEvent::Result { result, .. } = event {
                    assert_eq!(
                        result.success, success,
                        "chat={chat}, structured={structured}, late={late}, {reason}"
                    );
                    assert_eq!(result.result, if success { "Texte limité" } else { "" });
                    assert_eq!(
                        (result.usage.input_tokens, result.usage.output_tokens),
                        (12, 5)
                    );
                    assert_eq!(result.metadata["finish_reason"], reason);
                    assert!(stream.next().await.is_none());
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn tool_output_is_accepted_only_from_the_registered_output_tool() {
        for (finish, payload, expected) in [
            ("tool_use", Some(json!({"decision": true})), true),
            ("tool_use", Some(json!({"decision": "true"})), false),
            ("tool_use", None, false),
            ("length", Some(json!({"decision": true})), false),
        ] {
            let mut request = request(InferenceOrigin::Standalone);
            request.output = Output::ToolJson {
                name: "final_result".into(),
                schema: json!({"type":"object","properties":{"decision":{"type":"boolean"}},
                                "required":["decision"],"additionalProperties":false}),
            };
            let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
                Completion {
                    text: r#"{"decision":true}"#.into(),
                    structured_output: payload,
                    usage: Usage {
                        requests: 1,
                        ..Usage::default()
                    },
                    finish_reason: Some(finish.into()),
                    ..Completion::default()
                },
            ))])));
            let result = InferenceFacade::run(&driver, request).await;
            assert_eq!(result.success, expected);
            assert_eq!(
                result.structured_output,
                expected.then(|| json!({"decision": true}))
            );
            assert_eq!(result.usage.requests, 1);
        }
    }
}
