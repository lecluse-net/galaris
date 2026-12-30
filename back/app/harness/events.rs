//! The producer and sequence together identify an observation. Neither a
//! provider block ID nor an execution lease grants access to the stream.
use futures_util::{StreamExt, stream::BoxStream};
use serde::Serialize;
#[cfg(test)]
use std::time::Duration;
use uuid::Uuid;

use super::contracts::{AIResult, AgentEvent, AgentStream, InferenceError, InferenceRequest};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct AgentAttempt {
    pub call_id: Uuid,
    pub attempt_id: Uuid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "level", rename_all = "snake_case")]
pub(crate) enum Producer {
    AgentCall(AgentAttempt),
    LlmCall {
        call_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<AgentAttempt>,
    },
}

#[derive(Debug, Serialize)]
pub(crate) struct Envelope {
    pub producer: Producer,
    pub sequence: u64,
    #[serde(flatten)]
    pub event: AgentEvent,
}

/// A denied or malformed reply cannot publish its prompts, drafts, tool
/// frames, session handles or diagnostics. Keep the metered work visible.
pub(crate) fn redacted_failure(result: &AIResult, reason: InferenceError) -> AIResult {
    let mut failed = AIResult::from_prompts(String::new(), String::new());
    failed.cost = result.cost;
    failed.usage = result.usage;
    failed.execution_time = result.execution_time;
    failed.fail(reason);
    failed
}

impl AgentAttempt {
    fn stamp(self, result: &mut AIResult, sequence: u64) {
        result.metadata.insert(
            "producer".into(),
            serde_json::json!(Producer::AgentCall(self)),
        );
        result.metadata.insert("sequence".into(), sequence.into());
    }

    /// A buffered transport has no public deltas. Dropping the future
    /// interrupts the local read, never authorizes a second send. Only a
    /// local interruption returns None. A failed conclusion still has usage.
    #[cfg(test)]
    pub(crate) async fn supervised<E, F>(
        self,
        events: AgentStream,
        shutdown: &tokio_util::sync::CancellationToken,
        mut live: impl FnMut() -> F,
    ) -> Result<Option<AIResult>, E>
    where
        F: Future<Output = Result<bool, E>>,
    {
        self.supervised_with(events, shutdown, async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if !live().await? {
                    return Ok(());
                }
            }
        })
        .await
    }

    /// The owner monitors liveness until it can no longer run. Keep this
    /// future running across stream events until shutdown or closure.
    pub(crate) async fn supervised_with<E>(
        self,
        events: AgentStream,
        shutdown: &tokio_util::sync::CancellationToken,
        stopped: impl Future<Output = Result<(), E>>,
    ) -> Result<Option<AIResult>, E> {
        let drain = async {
            let mut observed = self.envelopes(None, events);
            while let Some(envelope) = observed.next().await {
                if let AgentEvent::Result { result } = envelope.event {
                    return Some(*result);
                }
            }
            None
        };
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => Ok(None),
            result = stopped => result.map(|()| None),
            result = drain => Ok(result),
        }
    }

    /// Validate closure before publishing the single conclusion.
    /// The caller still owns authorization, settlement and delivery.
    pub(crate) fn observe(
        self,
        request: &InferenceRequest,
        events: AgentStream,
    ) -> BoxStream<'_, Envelope> {
        self.envelopes(Some(request), events)
    }

    fn envelopes(
        self,
        request: Option<&InferenceRequest>,
        mut events: AgentStream,
    ) -> BoxStream<'_, Envelope> {
        Box::pin(async_stream::stream! {
            let producer = Producer::AgentCall(self);
            let mut sequence = 0;
            loop {
                sequence += 1;
                let mut result = match events.next().await {
                    Some(event @ AgentEvent::Message { .. }) => {
                        yield Envelope { producer, sequence, event };
                        continue;
                    }
                    Some(AgentEvent::Result { mut result }) => {
                        // Retain billable usage even if the adapter breaks its protocol.
                        match tokio::time::timeout(super::inference::DRIVER_CLOSE_TIMEOUT, events.next()).await {
                            Ok(None) => {}
                            Ok(Some(_)) => result.fail(InferenceError::Protocol(
                                "Harness emitted an event after its terminal result.",
                            )),
                            Err(_) => tracing::warn!("Harness did not close after completion"),
                        }
                        result
                    }
                    None => {
                        let mut result = request.map(AIResult::new)
                            .unwrap_or_else(|| AIResult::from_prompts(String::new(), String::new()));
                        result.fail(InferenceError::Protocol("Harness closed without a terminal result."));
                        Box::new(result)
                    }
                };
                drop(events);
                if request.is_none() && !result.success {
                    let reason = match result.metadata.get("error_code").and_then(|v| v.as_str()) {
                        Some("protocol") => InferenceError::Protocol("Invalid managed response."),
                        _ => InferenceError::Provider("Managed execution failed."),
                    };
                    *result = redacted_failure(&result, reason);
                }
                self.stamp(&mut result, sequence);
                yield Envelope { producer, sequence, event: AgentEvent::Result { result } };
                break;
            }
        })
    }
}

#[cfg(test)]
#[path = "tests/events/mod.rs"]
mod tests;
