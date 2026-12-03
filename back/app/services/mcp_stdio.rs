//! One short-lived stdio session with an administrator-configured MCP executable.

use super::{
    BTreeSet, BufRead, Duration, Failure, LEGACY, MAX_FRAME_BYTES, MAX_PAGES, PROBE_TIMEOUT,
    PageProgress, Result, RpcMessage, Value, Write, add_page, dispatch_gate, has_modern_continuation,
    json, receive, report_progress, result_frame, rpc_message, send,
};
use serde::Deserialize;
use std::{collections::BTreeMap, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

const SESSION_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_NOTIFICATIONS: usize = 1024;
const MAX_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(17);

#[derive(Deserialize)]
struct Executable {
    command: String,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    client_info: Value,
}

#[derive(Deserialize)]
struct ToolRequest {
    #[serde(flatten)]
    executable: Executable,
    params: Value,
    read_timeout: f64,
}

struct Session {
    process: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Session {
    fn start(executable: &Executable) -> Result<Self> {
        // A trusted Service owns the executable and arguments. Never assemble
        // a shell command or copy the application's ambient environment.
        let mut process = Command::new(&executable.command)
            .args(&executable.args)
            .env_clear()
            .envs(&executable.environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "could not start the configured MCP executable")?;
        let stdin = process.stdin.take().ok_or("missing MCP process input")?;
        let stdout = process.stdout.take().ok_or("missing MCP process output")?;
        Ok(Self {
            process,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
        })
    }

    async fn transmit(&mut self, method: &str, id: Option<u64>, params: Value) -> Result<()> {
        let mut message = json!({"jsonrpc":"2.0","method":method,"params":params});
        if let Some(id) = id {
            message["id"] = json!(id);
        }
        let mut bytes = serde_json::to_vec(&message).map_err(|_| "invalid MCP message")?;
        if bytes.len() as u64 >= MAX_FRAME_BYTES {
            return Err("MCP process request exceeds its byte limit".into());
        }
        bytes.push(b'\n');
        self.stdin
            .as_mut()
            .ok_or("MCP process input already closed")?
            .write_all(&bytes)
            .await
            .map_err(|_| "the MCP process did not accept the request".into())
    }

    async fn exchange(
        &mut self,
        method: &str,
        id: u64,
        params: Value,
        mut notify: impl FnMut(&Value) -> std::result::Result<(), &'static str>,
    ) -> Result<Value> {
        self.transmit(method, Some(id), params).await?;
        let mut bytes = Vec::new();
        let mut total = 0u64;
        for _ in 0..=MAX_NOTIFICATIONS {
            bytes.clear();
            (&mut self.stdout)
                .take(MAX_FRAME_BYTES.saturating_sub(total))
                .read_until(b'\n', &mut bytes)
                .await
                .map_err(|_| "MCP process response was interrupted")?;
            if !bytes.ends_with(b"\n") {
                return Err("the MCP process response was incomplete or oversized".into());
            }
            total += bytes.len() as u64;
            match rpc_message(&bytes, id)? {
                RpcMessage::Reply(reply) => return Ok(reply),
                RpcMessage::Notification(message) => notify(&message)?,
            }
        }
        Err("the MCP process exceeded its notification limit".into())
    }

    async fn initialize(&mut self, executable: &Executable) -> Result<()> {
        let reply = self
            .exchange(
                "initialize",
                1,
                json!({
                    "protocolVersion":LEGACY[0],
                    "clientInfo":executable.client_info,
                    "capabilities":{},
                }),
                |_| Ok(()),
            )
            .await?;
        if !reply["result"]["protocolVersion"]
            .as_str()
            .is_some_and(|version| LEGACY.contains(&version))
        {
            return Err("the MCP process could not negotiate a compatible protocol".into());
        }
        self.transmit("notifications/initialized", None, json!({})).await
    }

    async fn catalogue(&mut self) -> Result<Value> {
        let mut tools = Vec::new();
        let mut cursors = BTreeSet::new();
        let mut bytes = 0;
        let mut params = json!({});
        for id in 2..2 + MAX_PAGES as u64 {
            let reply = self.exchange("tools/list", id, params, |_| Ok(())).await?;
            if reply["error"]["code"] == -32601 && id == 2 {
                return Ok(json!({"kind":"catalogue","tools":tools}));
            }
            let result = &reply["result"];
            let page = result["tools"].as_array().ok_or("invalid MCP tool page")?;
            let next = add_page(&mut tools, &mut cursors, &mut bytes, page, result.get("nextCursor"), false)
                .map_err(|failure| match failure {
                    Failure::Unsupported => Failure::Remote("the MCP process catalogue exceeded its size limit"),
                    other => other,
                })?;
            match next {
                PageProgress::Next(cursor) => params = json!({"cursor":cursor}),
                PageProgress::Complete => return Ok(json!({"kind":"catalogue","tools":tools})),
                PageProgress::Truncated => return Err("the MCP process catalogue was truncated".into()),
            }
        }
        Err("the MCP process catalogue exceeded its page limit".into())
    }

    async fn close(mut self) {
        // EOF asks the server to stop. The host owns the whole process group
        // even if this session is cancelled or the executable has descendants.
        drop(self.stdin.take());
        drop(self.stdout);
        if timeout(SESSION_CLOSE_TIMEOUT, self.process.wait()).await.is_err() {
            let _ = self.process.start_kill();
            let _ = timeout(SESSION_CLOSE_TIMEOUT, self.process.wait()).await;
        }
    }
}

async fn discover(executable: Executable) -> Result<Value> {
    let mut session = Session::start(&executable)?;
    let result = timeout(MAX_DISCOVERY_TIMEOUT, async {
        session.initialize(&executable).await?;
        session.catalogue().await
    })
    .await
    .unwrap_or_else(|_| Err("the MCP process catalogue timed out".into()));
    session.close().await;
    result
}

async fn invoke(
    request: ToolRequest,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    if has_modern_continuation(&request.params) {
        return Err("the stdio session does not support a continuation envelope".into());
    }
    let budget = Duration::try_from_secs_f64(request.read_timeout)
        .map_err(|_| "invalid MCP stdio read timeout")?;
    let mut session = Session::start(&request.executable)?;
    let result = async {
        timeout(PROBE_TIMEOUT, session.initialize(&request.executable))
            .await
            .map_err(|_| "the MCP process handshake timed out")??;
        if !dispatch_gate(input, output, true)? {
            return Ok(json!({"kind":"aborted"}));
        }
        let token = request.params["_meta"].get("progressToken").cloned();
        let reply = timeout(budget, session.exchange("tools/call", 2, request.params, |message| {
            report_progress(output, token.as_ref(), message)
        }))
        .await
        .map_err(|_| "the submitted MCP process call timed out")??;
        result_frame(reply, true)
    }
    .await;
    session.close().await;
    result
}

fn runtime() -> std::result::Result<tokio::runtime::Runtime, &'static str> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not initialize the MCP stdio runtime")
}

fn finish(output: &mut impl Write, result: Result<Value>) -> std::result::Result<(), &'static str> {
    let frame = match result {
        Ok(value) => value,
        Err(Failure::Remote(message)) => json!({"kind":"failed","reason":message}),
        Err(_) => json!({"kind":"failed","reason":"the MCP process protocol failed"}),
    };
    send(output, frame)
}

pub fn discover_tools(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> std::result::Result<(), &'static str> {
    let executable = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid MCP stdio catalogue request")?;
    finish(output, runtime()?.block_on(discover(executable)))
}

pub fn invoke_tool(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> std::result::Result<(), &'static str> {
    let request = serde_json::from_value(receive(input)?).map_err(|_| "invalid MCP stdio call request")?;
    let result = runtime()?.block_on(invoke(request, input, output));
    finish(output, result)
}
