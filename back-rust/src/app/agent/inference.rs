use std::{collections::HashMap, time::Duration};

use futures_util::StreamExt;
use serde_json::Value;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

use super::contracts::{
    AIMessage, AIResult, AgentEvent, AgentStream, Completion, DriverEvent, InferenceDriver,
    InferenceError, InferenceRequest, Output, StreamMode,
};
use super::decision::{DecisionQuestions, DecisionResult, validate_questions};
use super::structured_output::{ResolvedOutput, StructuredMode};

mod retry;

use retry::CompletionFailure;
pub(super) use retry::OutputViolation;
pub(crate) use retry::{PhysicalAgentEvent, PhysicalAgentStream, ValidationRetry};

const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_DEADLINE_SECONDS: f64 = 31_536_000.0;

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
        mut request: InferenceRequest,
        cancellation: CancellationToken,
        output_validator: Option<OutputValidator>,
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
            let deadline = started + timeout;
            let mut messages = HashMap::new();
            let outcome = loop {
                let event = tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => break Err(InferenceError::Cancelled.into()),
                    event = timeout_at(deadline, driver_events.next()) => event,
                };
                match event {
                    // Parsed output is public only after the terminal check.
                    // In particular, keep rejected candidates and reasoning
                    // out of the committed message or call-event stream.
                    Ok(Some(Ok(DriverEvent::Message(_)))) if validator.is_some() => {}
                    Ok(Some(Ok(DriverEvent::Message(message)))) => {
                        match accumulate(&mut result, &mut messages, &message) {
                            Ok(true) => yield PhysicalAgentEvent::Message { message },
                            Ok(false) => {}
                            Err(error) => break Err(error.into()),
                        }
                    }
                    Ok(Some(Ok(DriverEvent::Completed(completion)))) => {
                        break apply_completion(
                            &mut result, completion, validator.as_ref(), expects_tool_output,
                            output_validator,
                        )
                    }
                    Ok(Some(Err(error))) => break Err(error.into()),
                    Ok(None) => break Err(InferenceError::Protocol("The driver closed without a terminal result.").into()),
                    Err(_) => break Err(InferenceError::Deadline.into()),
                }
            };
            // Once the driver reports a final outcome, release the transport. A
            // provider that leaves the connection open cannot extend the attempt.
            drop(driver_events);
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
) -> Result<(Duration, Option<StructuredValidation>), InferenceError> {
    if request.llm_id <= 0
        || request.run_id.is_nil()
        || request.purpose.trim().is_empty()
        || request.purpose.chars().count() > 120
        || request.prompt.trim().is_empty()
    {
        return Err(InferenceError::InvalidRequest(
            "An inference requires a run, model, purpose and prompt.",
        ));
    }
    let parameters = &request.parameters;
    if parameters
        .temperature
        .is_some_and(|value| !(0.0..=2.0).contains(&value))
        || parameters
            .top_p
            .is_some_and(|value| !(0.0..=1.0).contains(&value))
        || parameters.max_output_tokens == Some(0)
    {
        return Err(InferenceError::InvalidRequest(
            "Invalid model sampling parameters.",
        ));
    }
    let timeout = match request.deadline_seconds {
        Some(seconds) if seconds > 0.0 && seconds <= MAX_DEADLINE_SECONDS => {
            Duration::from_secs_f64(seconds)
        }
        Some(_) => {
            return Err(InferenceError::InvalidRequest(
                "Invalid inference deadline.",
            ));
        }
        None => DEFAULT_CALL_TIMEOUT,
    };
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
                || name.len() > 64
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
    if text.starts_with('{') {
        return text;
    }
    for (offset, _) in text.match_indices("```") {
        let Some((language, body)) = text[offset + 3..].split_once('\n') else {
            continue;
        };
        if !body.starts_with('{')
            || !language
                .trim_end_matches('\r')
                .chars()
                .all(|character| character == '_' || character.is_alphanumeric())
        {
            continue;
        }
        for (end, _) in body.match_indices("```") {
            let candidate = body[..end].trim_end();
            if candidate.ends_with('}') {
                return candidate;
            }
        }
        let candidate = body.trim_end();
        if candidate.ends_with('}') {
            return candidate;
        }
    }
    text
}

fn accumulate(
    result: &mut AIResult,
    positions: &mut HashMap<String, usize>,
    message: &AIMessage,
) -> Result<bool, InferenceError> {
    let previous = message
        .stream_id
        .as_ref()
        .and_then(|id| positions.get(id))
        .map(|&position| &mut result.messages[position]);
    if let Some(previous) = previous {
        if previous.message_type != message.message_type
            || previous.tool_name != message.tool_name
            || previous.tool_call_external_id != message.tool_call_external_id
            || previous.stream_complete == Some(true)
        {
            return Err(InferenceError::Protocol(
                "The driver reused a completed stream or changed its identity.",
            ));
        }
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
        return Ok(true);
    }
    if !message.visible() {
        return Ok(false);
    }
    if let Some(id) = &message.stream_id {
        positions.insert(id.clone(), result.messages.len());
    }
    if let Some(name) = &message.tool_name
        && name != "thinking"
        && message.tool_result.is_some()
        && !result.tools_used.contains(name)
    {
        result.tools_used.push(name.clone());
    }
    let mut snapshot = message.clone();
    snapshot.stream_mode = StreamMode::Snapshot;
    result.messages.push(snapshot);
    Ok(true)
}

fn apply_completion(
    result: &mut AIResult,
    completion: Completion,
    validator: Option<&StructuredValidation>,
    expects_tool_output: bool,
    output_validator: Option<OutputValidator>,
) -> Result<(), CompletionFailure> {
    result.usage = completion.usage;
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
    if let Some(reason) = completion.finish_reason {
        let terminal_tool = matches!(reason.as_str(), "tool_calls" | "function_call" | "tool_use")
            && expects_tool_output
            && (completion.structured_output.is_some()
                || completion.output_retry_assistant.is_some());
        let incomplete = !terminal_tool
            && matches!(
                reason.as_str(),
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
        result
            .metadata
            .insert("finish_reason".into(), Value::String(reason));
        if incomplete {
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
    use crate::app::agent::contracts::{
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
        for origin in [
            InferenceOrigin::Task {
                task_id: id,
                attempt_id: id,
            },
            InferenceOrigin::Conversation { round_id: id },
            InferenceOrigin::Deep {
                session_id: id,
                submission_id: id,
            },
        ] {
            let driver = ScriptedDriver(Mutex::new(Some(vec![
                Ok(DriverEvent::Message(AIMessage::text("Texte ".into(), "1"))),
                Ok(DriverEvent::Message(AIMessage::text(
                    "provisoire".into(),
                    "1",
                ))),
                Ok(DriverEvent::Completed(Completion {
                    text: "Réponse finale".into(),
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
                AgentEvent::Message { .. },
                AgentEvent::Message { .. },
                AgentEvent::Result { result },
            ] = events.as_slice()
            else {
                panic!("expected two fragments and one result")
            };
            assert_eq!(result.messages[0].content, "Texte provisoire");
            assert_eq!(result.result, "Réponse finale");
            assert_eq!(result.usage.requests, 1);
        }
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
        let result = InferenceFacade::run(&driver, request).await;
        assert!(!result.success);
        assert!(result.structured_output.is_none());
        assert_eq!(result.usage.requests, 1);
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
