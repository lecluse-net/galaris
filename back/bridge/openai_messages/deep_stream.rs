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
mod tests {
    use super::*;

    #[tokio::test]
    async fn unset_harness_deadlines_do_not_expire() {
        let start = std::time::Instant::now();
        let settings = ExecutionPolicy::default();
        for seconds in [
            settings.execution_timeout_seconds,
            settings.idle_timeout_seconds,
        ] {
            let at = super::super::deadline(start, seconds);
            assert!(at.is_none());
            assert_eq!(super::super::before(at, async { 7 }).await, Some(7));
        }
        let at = super::super::deadline(start, Some(0.001));
        assert!(at.is_some());
        assert_eq!(
            super::super::before(at, std::future::pending::<()>()).await,
            None
        );
    }

    #[test]
    fn external_deep_stream_requires_a_single_complete_text_result() {
        let start = ": online\r\n\r\ndata: {\"choices\":[\r\ndata: {\"delta\":{\"content\":\"été\"}}]}\r\n\r\n";
        let stop = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
        let usage = "data: {\"choices\":[],\"usage\":{\"completion_tokens\":1}}\n\n";
        let end = "data: [DONE]\n\n";
        let decode = |body: String, policy: ExecutionPolicy| {
            let mut stream = Stream::default();
            for byte in body.as_bytes().chunks(1) {
                stream.push(byte, &policy)?;
            }
            stream.finish().map(|(text, usage, _)| (text, usage))
        };
        let complete = format!("{start}{stop}{usage}{end}");
        assert_eq!(
            decode(complete.clone(), ExecutionPolicy::default()),
            Some(("été".into(), json!({"completion_tokens":1})))
        );
        let partial = complete.replace("stop", "length");
        let mut stream = Stream::default();
        stream
            .push(
                format!("extension: 1\n{partial}").as_bytes(),
                &ExecutionPolicy::default(),
            )
            .unwrap();
        let (text, _, trace) = stream.finish().unwrap();
        assert_eq!(text, "été");
        assert!(trace.length_limited);
        for body in [
            format!("{start}{end}"),
            format!("{start}{stop}"),
            format!("{start}{stop}{start}{end}"),
            format!("{complete}{end}"),
            format!("{complete}data: partial"),
            format!("{start}data: {{\"error\":\"failed\"}}\n\n{stop}{end}"),
            format!(
                "{start}data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{}}]}}}}]}}\n\n{stop}{end}"
            ),
        ] {
            assert!(decode(body, ExecutionPolicy::default()).is_none());
        }
        assert!(
            decode(
                complete.clone(),
                ExecutionPolicy {
                    max_stream_bytes: complete.len() as u64 - 1,
                    ..Default::default()
                }
            )
            .is_none()
        );
        assert!(
            decode(
                complete,
                ExecutionPolicy {
                    max_message_bytes: 4,
                    ..Default::default()
                }
            )
            .is_none()
        );
    }

    #[test]
    fn semantic_result_supersedes_progress_without_accepting_late_effects() {
        let mut frames =
            String::from("data: {\"choices\":[{\"delta\":{\"content\":\"Working\"}}]}\n\n");
        for text in ["Inspect", "ing"] {
            let message =
                json!({"type":"tool","tool_name":"thinking","stream_id":"r1","content":text});
            frames.push_str(&format!(
                "event: galaris.agent-message/v1\ndata: {message}\n\n"
            ));
        }
        let terminal = "event: galaris.agent-result/v1\ndata: {\"result\":\"Done\",\"success\":true,\"usage\":{\"requests\":2}}\n\n";
        let decode = |frames: String| {
            let mut stream = Stream::default();
            for chunk in frames.as_bytes().chunks(3) {
                stream.push(chunk, &ExecutionPolicy::default())?;
            }
            stream.finish()
        };
        let end = "data: [DONE]\n\n";
        let (text, _, trace) = decode(format!("{frames}{terminal}{end}")).unwrap();
        assert_eq!(text, "Done");
        assert_eq!(trace.messages.len(), 1);
        assert_eq!(trace.messages[0].content, "Inspecting");
        assert_eq!(trace.terminal.unwrap()["usage"]["requests"], 2);
        assert!(decode(format!("{frames}{terminal}{terminal}{end}")).is_none());
        assert!(decode(format!("{frames}{terminal}{frames}{end}")).is_none());
        assert!(decode(format!("{frames}{terminal}{end}").replace("true", "false")).is_none());
    }
}
