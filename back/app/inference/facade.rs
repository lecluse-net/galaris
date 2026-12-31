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
pub(crate) use sanitization::strip_history_headers;

use retry::CompletionFailure;
pub(super) use retry::OutputViolation;
pub(crate) use retry::{PhysicalAgentEvent, PhysicalAgentStream, ValidationRetry};
use sanitization::ResponseSanitizer;

// A terminal event ends generation. A producer which never closes can
// otherwise strand the consumer and its lease after a complete answer.
pub(crate) const DRIVER_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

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
        let conversation = matches!(
            request.origin,
            InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. }
        );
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
            let mut sanitizer = if conversation {
                ResponseSanitizer::conversation()
            } else {
                ResponseSanitizer::default()
            };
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
            if validator.is_none() {
                sanitizer.answer(&mut result.result);
            }
            // Some drivers close the turn without sending a final block snapshot.
            for message in sanitizer.finish(&mut result.messages) {
                yield PhysicalAgentEvent::Message { message };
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
#[path = "tests/inference/mod.rs"]
mod tests;
