//! The producer and sequence together identify an observation. Neither a
//! provider block ID nor an execution lease grants access to the stream.
use futures_util::{StreamExt, stream::BoxStream};
use serde::Serialize;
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

impl AgentAttempt {
    fn stamp(self, result: &mut AIResult, sequence: u64) {
        result.metadata.insert(
            "producer".into(),
            serde_json::json!(Producer::AgentCall(self)),
        );
        result.metadata.insert("sequence".into(), sequence.into());
    }

    /// A buffered transport has no public deltas. Dropping the future
    /// interrupts the local read, never authorizes a second send.
    pub(crate) async fn supervised<E, F>(
        self,
        events: AgentStream,
        shutdown: &tokio_util::sync::CancellationToken,
        mut live: impl FnMut() -> F,
    ) -> Result<Option<AIResult>, E>
    where
        F: Future<Output = Result<bool, E>>,
    {
        let watch = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if !live().await? {
                    return Ok(None);
                }
            }
        };
        let drain = async {
            let mut observed = self.envelopes(None, events);
            while let Some(envelope) = observed.next().await {
                if let AgentEvent::Result { result } = envelope.event {
                    return result.success.then_some(*result);
                }
            }
            None
        };
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => Ok(None),
            result = watch => result,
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
                            Err(_) => result.fail(InferenceError::Protocol(
                                "Harness did not close after its terminal result.",
                            )),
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
                self.stamp(&mut result, sequence);
                yield Envelope { producer, sequence, event: AgentEvent::Result { result } };
                break;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::contracts::AIMessage;
    use super::*;
    use futures_util::stream;
    use serde_json::json;

    #[tokio::test]
    async fn attempt_owns_sequence_and_stops_at_one_terminal_even_if_adapter_breaks_protocol() {
        let call_id = Uuid::new_v4();
        let request: InferenceRequest = serde_json::from_value(json!({
            "run_id":call_id,"llm_id":1,"prompt":"test","purpose":"agent.exec"
        }))
        .unwrap();
        let fragment = || AgentEvent::Message {
            message: AIMessage::text("answer".into(), "same-block"),
        };
        for case in ["closed", "missing", "extra", "duplicate", "stalled"] {
            let attempt = AgentAttempt {
                call_id,
                attempt_id: Uuid::new_v4(),
            };
            let mut source = vec![fragment(), fragment()];
            let candidate = || {
                let mut result = AIResult::new(&request);
                result.cost = 0.125;
                result.result = "provisional".into();
                AgentEvent::Result {
                    result: Box::new(result),
                }
            };
            if case != "missing" {
                source.push(candidate());
            }
            match case {
                "extra" => source.push(fragment()),
                "duplicate" => source.push(candidate()),
                _ => {}
            }
            let source = if case == "stalled" {
                stream::iter(source).chain(stream::pending()).boxed()
            } else {
                stream::iter(source).boxed()
            };
            let events = tokio::time::timeout(
                Duration::from_secs(10),
                attempt.observe(&request, source).collect::<Vec<_>>(),
            )
            .await
            .expect("a harness cannot hold the conclusion indefinitely");
            assert_eq!(events.len(), 3);
            for (index, event) in events.iter().enumerate() {
                assert_eq!(event.sequence, index as u64 + 1);
                assert_eq!(event.producer, Producer::AgentCall(attempt));
            }
            let terminal = serde_json::to_value(&events[2]).unwrap();
            assert_eq!(terminal["producer"]["level"], "agent_call");
            assert_eq!(
                terminal["producer"]["attempt_id"],
                json!(attempt.attempt_id)
            );
            assert_eq!(terminal["result"]["success"], case == "closed", "{case}");
            if case != "missing" {
                assert_eq!(terminal["result"]["cost"], 0.125);
            }
            if case != "closed" {
                assert_eq!(terminal["result"]["result"], "");
            }
            assert_eq!(
                terminal["result"]["metadata"]["producer"],
                terminal["producer"]
            );
            assert_eq!(terminal["result"]["metadata"]["sequence"], 3);
        }
    }
}
