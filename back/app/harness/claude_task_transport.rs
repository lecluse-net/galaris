//! One governed Task turn over the pinned Claude Code SDK wire. Tool callbacks
//! cross back to the Task host, which remains the authority for their effects.

use std::collections::HashSet;
use std::io;
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::process::Command;
use tokio::time::timeout;

const CLI_FRAME: usize = 1024 * 1024;
const HOST_FRAME: usize = 2 * 1024 * 1024;
const PRE_TOOL: &str = "galaris-pre-tool";
const TOOL_FAILURE: &str = "galaris-tool-failure";
const INIT: &str = "galaris-initialize";
const INTERRUPT: &str = "galaris-interrupt";
const CONTROL_LIMIT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Turn {
    model: String,
    system_prompt_file: String,
    allowed_tools: Vec<String>,
    governed_tools: bool,
    max_turns: usize,
    resume: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HostMessage {
    Prompt { bytes: u64 },
    Reply { id: String, bytes: Option<u64> },
    Interrupt,
    Abort,
}

pub(super) fn run() -> ExitCode {
    let result = (|| {
        let config = super::Config::from_env().map_err(|_| "configuration")?;
        super::bind_parent(config.worker).map_err(|_| "worker")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "runtime")?;
        let result = runtime.block_on(relay());
        // Tokio's stdin reader can be blocked on the host's pipe. Do not join
        // it during exit, notably if the child dies before the host sends EOF.
        runtime.shutdown_background();
        result
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(stage) => {
            eprintln!("Claude Task transport failed ({stage})");
            ExitCode::FAILURE
        }
    }
}

async fn relay() -> Result<(), &'static str> {
    let mut host = Frames::new(BufReader::new(tokio::io::stdin()), HOST_FRAME);
    let turn = timeout(CONTROL_LIMIT, host.read())
        .await
        .map_err(|_| "configuration timeout")?
        .map_err(|_| "configuration frame")?
        .and_then(|bytes| serde_json::from_slice::<Turn>(&bytes).ok())
        .ok_or("configuration frame")?;
    let mut command = Command::new(std::env::current_exe().map_err(|_| "launcher path")?);
    command
        .args([
            "--output-format",
            "stream-json",
            "--verbose",
            "--system-prompt",
            "",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--include-partial-messages",
            "--setting-sources=",
            "--system-prompt-snapshot",
            "off",
            "--input-format",
            "stream-json",
        ])
        .arg(format!("--model={}", turn.model))
        .arg(format!("--system-prompt-file={}", turn.system_prompt_file))
        .arg(format!("--max-turns={}", turn.max_turns));
    if let Some(resume) = turn.resume {
        command.arg(format!("--resume={resume}"));
    }
    if turn.governed_tools {
        command.args([
            "--mcp-config",
            r#"{"mcpServers":{"galaris":{"type":"sdk","name":"galaris"}}}"#,
        ]);
        if !turn.allowed_tools.is_empty() {
            command.arg(format!("--allowedTools={}", turn.allowed_tools.join(",")));
        }
    }
    let mut child = command
        .env("GALARIS_CLAUDE_WORKER_PID", std::process::id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "spawn")?;
    let mut input = child.stdin.take().ok_or("CLI input")?;
    let mut output = Frames::new(
        BufReader::new(child.stdout.take().ok_or("CLI output")?),
        CLI_FRAME,
    );
    let mut host_output = tokio::io::stdout();
    let hooks = if turn.governed_tools {
        json!({
            "PreToolUse": [{"matcher": null, "hookCallbackIds": [PRE_TOOL], "onFailure": "block"}],
            "PostToolUseFailure": [{"matcher": null, "hookCallbackIds": [TOOL_FAILURE], "onFailure": "block"}]
        })
    } else {
        Value::Null
    };
    write(
        &mut input,
        &control(INIT, json!({"subtype": "initialize", "hooks": hooks})),
    )
    .await?;
    let init_deadline = tokio::time::sleep(CONTROL_LIMIT);
    tokio::pin!(init_deadline);
    let mut ready = false;
    let mut prompted = false;
    let mut terminal = false;
    let mut interrupted = false;
    let mut abort = false;
    let mut pending = HashSet::new();
    let mut callback_ids = HashSet::new();
    let outcome = async { loop {
        tokio::select! {
            _ = &mut init_deadline, if !ready => break Err("initialize timeout"),
            data = host.read() => {
                let Some(data) = data.map_err(|_| "host frame")? else { break Ok(()); };
                let message = serde_json::from_slice(&data).map_err(|_| "host message")?;
                match message {
                    HostMessage::Prompt { bytes } if ready && !prompted => {
                        prompted = true;
                        write_body(
                            &mut host, &mut input, bytes,
                            br#"{"type":"user","message":{"role":"user","content":"#,
                            b"},\"parent_tool_use_id\":null,\"session_id\":\"default\",\"client_composed\":true}\n",
                        ).await?;
                    }
                    HostMessage::Reply { id, bytes } => {
                        match (pending.remove(&id), bytes) {
                            (true, Some(bytes)) => {
                                let id = serde_json::to_string(&id).map_err(|_| "encode callback identifier")?;
                                let header = format!(
                                    r#"{{"type":"control_response","response":{{"subtype":"success","request_id":{id},"response":"#
                                );
                                write_body(&mut host, &mut input, bytes, header.as_bytes(), b"}}\n").await?;
                            }
                            (true, None) => write(&mut input, &refuse(&id)).await?,
                            (false, Some(bytes)) => host.copy_body(&mut tokio::io::sink(), bytes).await?,
                            (false, None) => {}
                        }
                    }
                    HostMessage::Interrupt if prompted && !terminal && !interrupted => {
                        interrupted = true;
                        write(&mut input, &control(INTERRUPT, json!({"subtype": "interrupt"}))).await?;
                    }
                    HostMessage::Abort => { abort = true; break Ok(()); }
                    _ => break Err("host state"),
                }
            }
            data = output.read() => {
                let Some(data) = data.map_err(|_| "CLI frame")? else {
                    break if terminal { Ok(()) } else { Err("CLI exited before result") };
                };
                let Some(frame) = parse_cli(&data)? else { continue; };
                match frame["type"].as_str() {
                    Some("control_response") => match frame["response"]["request_id"].as_str() {
                        Some(INIT) if !ready && initialize_ok(&frame["response"], turn.governed_tools) => {
                            ready = true;
                            write(&mut host_output, &json!({"type": "ready"})).await?;
                        }
                        Some(INIT) => break Err("CLI rejected guarded initialization"),
                        Some(INTERRUPT) if interrupted => {
                            write(&mut host_output, &json!({
                                "type": "interrupted", "ok": frame["response"]["subtype"] == "success"
                            })).await?;
                        }
                        _ => {}
                    },
                    Some("control_request") => {
                        let id = frame["request_id"].as_str().filter(|id| !id.is_empty())
                            .ok_or("CLI callback identifier")?;
                        let request = &frame["request"];
                        let inbound = match request["subtype"].as_str() {
                            Some("mcp_message") if turn.governed_tools && request["server_name"] == "galaris" => {
                                Some(json!({"type": "mcp", "id": id, "message": request["message"]}))
                            }
                            Some("hook_callback") if turn.governed_tools && matches!(
                                request["callback_id"].as_str(), Some(PRE_TOOL | TOOL_FAILURE)
                            ) => Some(json!({
                                "type": "hook", "id": id, "hook": request["callback_id"],
                                "input": request["input"], "tool_use_id": request["tool_use_id"]
                            })),
                            _ => None,
                        };
                        if let Some(inbound) = inbound {
                            if !callback_ids.insert(id.to_owned()) {
                                break Err("duplicate CLI callback");
                            }
                            pending.insert(id.to_owned());
                            write(&mut host_output, &inbound).await?;
                        } else {
                            write(&mut input, &refuse(id)).await?;
                        }
                    }
                    Some("control_cancel_request") => {
                        if let Some(id) = frame["request_id"].as_str().filter(|id| pending.remove(*id)) {
                            write(&mut host_output, &json!({"type": "cancel", "id": id})).await?;
                        }
                    }
                    Some("stream_event" | "result") if prompted && !terminal => {
                        terminal = frame["type"] == "result";
                        write(&mut host_output, &frame).await?;
                    }
                    _ => {}
                }
            }
        }
    }}.await;
    drop(input);
    if outcome.is_ok() && !abort && timeout(Duration::from_secs(5), child.wait()).await.is_ok() {
        return outcome;
    }
    let _ = child.kill().await;
    outcome
}

fn initialize_ok(response: &Value, governed: bool) -> bool {
    response["subtype"] == "success"
        && (!governed
            || (response["response"]["hook_on_failure_supported"] == true
                && response["response"]["hooks_applied"] != false))
}

fn control(id: &str, data: Value) -> Value {
    json!({"type": "control_request", "request_id": id, "request": data})
}

fn refuse(id: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": id, "error": "Galaris did not admit the callback"}
    })
}

fn parse_cli(bytes: &[u8]) -> Result<Option<Value>, &'static str> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Ok(None);
    }
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|_| "CLI JSON")
}

async fn write(output: &mut (impl AsyncWrite + Unpin), frame: &Value) -> Result<(), &'static str> {
    let mut data = serde_json::to_vec(frame).map_err(|_| "encode frame")?;
    data.push(b'\n');
    output.write_all(&data).await.map_err(|_| "write frame")?;
    output.flush().await.map_err(|_| "flush frame")
}

async fn write_body(
    host: &mut Frames<impl AsyncBufRead + Unpin>,
    output: &mut (impl AsyncWrite + Unpin),
    bytes: u64,
    header: &[u8],
    suffix: &[u8],
) -> Result<(), &'static str> {
    // The host serializes the payload using the existing application budgets.
    // Relay admitted attachments and tool results without accumulating another
    // full copy in Rust or imposing the control-frame limit on them.
    output
        .write_all(header)
        .await
        .map_err(|_| "write body header")?;
    host.copy_body(output, bytes).await?;
    output
        .write_all(suffix)
        .await
        .map_err(|_| "write body suffix")?;
    output.flush().await.map_err(|_| "flush body")
}

// Keep partial frames across cancelled select branches, with the size bound
// applied before copying each chunk. Never log the payload on parse failure.
struct Frames<R> {
    reader: R,
    limit: usize,
    pending: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> Frames<R> {
    fn new(reader: R, limit: usize) -> Self {
        Self {
            reader,
            limit,
            pending: Vec::new(),
        }
    }

    async fn read(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let available = self.reader.fill_buf().await?;
            if available.is_empty() {
                return Ok((!self.pending.is_empty()).then(|| std::mem::take(&mut self.pending)));
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let count = newline.map_or(available.len(), |index| index + 1);
            if self.pending.len() + count > self.limit {
                return Err(io::Error::other("Claude frame exceeds its limit"));
            }
            self.pending.extend_from_slice(&available[..count]);
            self.reader.consume(count);
            if newline.is_some() {
                return Ok(Some(std::mem::take(&mut self.pending)));
            }
        }
    }

    async fn copy_body(
        &mut self,
        output: &mut (impl AsyncWrite + Unpin),
        size: u64,
    ) -> Result<(), &'static str> {
        let copied = tokio::io::copy(&mut (&mut self.reader).take(size), output)
            .await
            .map_err(|_| "copy body")?;
        if copied != size {
            return Err("incomplete body");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_initialization_fails_closed_when_guards_are_not_supported_or_bound() {
        let mut response = json!({"subtype": "success", "response": {}});
        assert!(initialize_ok(&response, false));
        assert!(!initialize_ok(&response, true));
        response["response"]["hook_on_failure_supported"] = json!(true);
        assert!(initialize_ok(&response, true));
        response["response"]["hooks_applied"] = json!(false);
        assert!(!initialize_ok(&response, true));
    }

    #[tokio::test]
    async fn frames_keep_chunk_boundaries_and_refuse_overlong_data_before_copying() {
        let reader = BufReader::with_capacity(2, &b"{\"a\":1}\r\n123456789012\n"[..]);
        let mut frames = Frames::new(reader, 10);
        let line = frames.read().await.unwrap().unwrap();
        assert_eq!(parse_cli(&line).unwrap(), Some(json!({"a": 1})));
        assert!(frames.read().await.is_err());
        assert!(parse_cli(b"[private debug]").unwrap().is_none());
        assert!(parse_cli(b"{private invalid data}").is_err());
    }

    #[tokio::test]
    async fn bodies_bypass_the_control_limit_without_consuming_the_next_frame() {
        let mut frames = Frames::new(
            BufReader::new(&b"{\"attachment\": \"payload\"}next\n"[..]),
            5,
        );
        let mut output = Vec::new();
        write_body(&mut frames, &mut output, 25, b"[", b"]\n")
            .await
            .unwrap();
        assert_eq!(output, b"[{\"attachment\": \"payload\"}]\n");
        assert_eq!(frames.read().await.unwrap().unwrap(), b"next\n");
        assert!(frames.copy_body(&mut tokio::io::sink(), 1).await.is_err());
    }
}
