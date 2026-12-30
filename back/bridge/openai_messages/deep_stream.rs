//! OpenAI SSE and optional Galaris trace events for direct Deep submissions. Keep deltas private
//! until the stream ends and the consumer rechecks publication authority.

use serde_json::{Value, json};

use super::ExecutionPolicy;

#[derive(Default)]
struct Stream {
    event_name: String,
    trace: super::trace::Trace,
    line: Vec<u8>,
    data: String,
    text: String,
    usage: Option<Value>,
    stopped: bool,
    done: bool,
    bytes: u64,
}

impl Stream {
    fn push(&mut self, chunk: &[u8], policy: &ExecutionPolicy) -> Option<()> {
        self.bytes = self.bytes.checked_add(chunk.len() as u64)?;
        if self.bytes > policy.max_stream_bytes {
            return None;
        }
        // Split on bytes, not strings. An HTTP chunk may end in the middle of
        // a UTF-8 code point or of the CRLF terminating a line.
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if (self.line.len() + self.data.len() + part.len()) as u64 > policy.max_result_bytes {
                return None;
            }
            self.line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let line = std::str::from_utf8(&self.line)
                .ok()?
                .trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let data = std::mem::take(&mut self.data);
                    self.event(data.trim(), policy)?;
                }
                self.event_name.clear();
            } else if let Some(name) = line.strip_prefix("event:") {
                if self.done {
                    return None;
                }
                self.event_name = name.trim().to_owned();
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
                self.data.push('\n');
            }
            // SSE extensions, IDs and comments do not change the payload.
            // Named events are still dispatched and checked by event().
            self.line.clear();
        }
        Some(())
    }

    fn event(&mut self, data: &str, policy: &ExecutionPolicy) -> Option<()> {
        if self.done {
            return None;
        }
        if !matches!(self.event_name.as_str(), "" | "message") {
            let raw: serde_json::Value = serde_json::from_str(data).ok()?;
            return match self.event_name.as_str() {
                "galaris.deep-session/v1" if !self.stopped => {
                    let session = raw["session"].as_str()?;
                    if session.is_empty()
                        || session.len() > 512
                        || !session.bytes().all(|b| b.is_ascii_graphic())
                        || self
                            .trace
                            .native_session
                            .as_deref()
                            .is_some_and(|s| s != session)
                    {
                        return None;
                    }
                    self.trace.native_session = Some(session.to_owned());
                    Some(())
                }
                "galaris.agent-message/v1" if !self.stopped => self.trace.append(raw, policy),
                "galaris.agent-result/v1" => {
                    self.trace.conclude(raw, policy)?;
                    self.stopped = true;
                    Some(())
                }
                _ => None,
            };
        }
        if data == "[DONE]" {
            self.done = true;
            return self.stopped.then_some(());
        }
        if self.trace.terminal.is_some() {
            return None;
        }
        let body: Value = serde_json::from_str(data).ok()?;
        if !body["error"].is_null() || !body["galaris"].is_null() {
            return None;
        }
        let choices = body["choices"].as_array()?;
        if body["usage"].is_object() {
            self.usage = Some(body["usage"].clone());
        }
        if choices.is_empty() {
            return (self.stopped && body["usage"].is_object()).then_some(());
        }
        let [choice] = choices.as_slice() else {
            return None;
        };
        let delta = &choice["delta"];
        if self.stopped
            || !delta.is_object()
            || !(choice["index"].is_null() || choice["index"] == 0)
            || !(delta["role"].is_null() || delta["role"] == "assistant")
            || !(delta["tool_calls"].is_null() || delta["tool_calls"] == json!([]))
            || !delta["function_call"].is_null()
            || !delta["refusal"].is_null()
        {
            return None;
        }
        if !delta["content"].is_null() {
            let text = delta["content"].as_str()?;
            if (self.text.len() + text.len()) as u64 > policy.max_message_bytes {
                return None;
            }
            self.text.push_str(text);
        }
        if !choice["finish_reason"].is_null() {
            match choice["finish_reason"].as_str()? {
                "stop" => {}
                "length" => self.trace.length_limited = true,
                _ => return None,
            }
            self.stopped = true;
        }
        Some(())
    }

    fn finish(self) -> Option<(String, Value, super::trace::Trace)> {
        if !self.done || !self.line.is_empty() || !self.data.is_empty() {
            return None;
        }
        let text = match self.trace.terminal.as_ref().and_then(|v| v.get("result")) {
            Some(result) => result.as_str()?.to_owned(),
            None => self.text,
        };
        Some((text, self.usage.unwrap_or_default(), self.trace))
    }
}

pub(super) async fn receive(
    response: &mut reqwest::Response,
    policy: &ExecutionPolicy,
    mut deadline: Option<tokio::time::Instant>,
) -> Option<(String, Value, super::trace::Trace)> {
    let mut stream = Stream::default();
    while let Some(chunk) = super::before(deadline, response.chunk()).await?.ok()? {
        let before = stream.text.len();
        stream.push(&chunk, policy)?;
        // Reset only on usable text. Heartbeats and fragmented lines cannot
        // prolong an otherwise silent operation.
        if stream.text.len() > before {
            deadline = super::deadline(std::time::Instant::now(), policy.idle_timeout_seconds);
        }
        if stream.done {
            // A terminal frame is not proof of a clean close. Apply one
            // deadline to the entire tail, even if heartbeats continue.
            let limit = std::time::Duration::from_secs_f64(policy.stream_close_timeout_seconds);
            return tokio::time::timeout(limit, async {
                while let Some(chunk) = response.chunk().await.ok()? {
                    stream.push(&chunk, policy)?;
                }
                stream.finish()
            })
            .await
            .ok()?;
        }
    }
    None
}

#[cfg(test)]
#[path = "tests/deep_stream/mod.rs"]
mod tests;
