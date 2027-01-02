//! Native transport for the pinned Claude Agent SDK command-line executable.

use galaris_bridge_claude_agent::frames;
pub(crate) mod execution;
mod session;
mod steering;
pub(crate) use steering::SteeringSignal;
mod tools;
pub(crate) use tools::{ApprovalReceipt, DirectoryProposal};
mod wire;

use std::{
    fs::{DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

use async_stream::try_stream;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, BufReader},
    process::{Child, ChildStderr, ChildStdin, Command},
    task::JoinHandle,
};
use url::{Host, Url};
use uuid::Uuid;

use crate::app::{
    inference::contracts::{
        DriverEvent, DriverStream, InferenceDriver, InferenceError, InferenceOrigin,
        InferenceRequest, Output,
    },
    conversation::deep_tools::DeepTeamDirectory,
    inference::embedded_anthropic::ClaudeInputImage,
    services::team_directory::DirectoryReads,
};

pub(crate) use self::session::{
    PendingToolSession, SessionReceipt, TextSession, ToolContinuation, ToolDecision,
    tool_history_commitment_for,
};
use self::wire::{ClaudeTrace, FrameReader, send_frame, user_prompt};

// Keep this version aligned with the pinned CLI in the server image.
const SDK_VERSION: &str = "0.2.200";
const INITIALIZE_ID: &str = "galaris-initialize";

/// Opaque gateway authority created after the runtime owner admits this run.
pub(crate) struct ClaudeGrant {
    run_id: Uuid,
    llm_id: i32,
    credential: String,
}

impl ClaudeGrant {
    pub(crate) fn new(run_id: Uuid, llm_id: i32, credential: String) -> Self {
        Self {
            run_id,
            llm_id,
            credential,
        }
    }
}

/// The executable and gateway are supplied by the backend, never by a prompt.
pub(crate) struct ClaudeConfig {
    binary: PathBuf,
    workspace_root: PathBuf,
    gateway: Url,
    wire_model: String,
    grant: ClaudeGrant,
    session: Option<SessionConfig>,
    mounted_tools: Option<tools::MountedTools>,
    steering: Option<SteeringSignal>,
    chat_image: Option<ClaudeInputImage>,
}

struct SessionConfig {
    id: Uuid,
    resume: Option<SessionResume>,
    receipt: Option<SessionReceipt>,
}

enum SessionResume {
    Retained(TextSession),
    Approval(ToolContinuation),
}

impl SessionResume {
    fn restore(&self, workspace: &Path) -> Result<(), InferenceError> {
        match self {
            Self::Retained(session) => session.restore(workspace),
            Self::Approval(session) => session.restore(workspace),
        }
    }

    fn tool_ids(&self) -> Result<Vec<String>, InferenceError> {
        match self {
            Self::Retained(session) => {
                Ok(session.tools()?.into_iter().map(|tool| tool.id).collect())
            }
            Self::Approval(session) => Ok(session.historical_tool_ids.clone()),
        }
    }
}

impl ClaudeConfig {
    pub(crate) fn new(
        binary: PathBuf,
        workspace_root: PathBuf,
        gateway: Url,
        wire_model: String,
        grant: ClaudeGrant,
    ) -> Result<Self, InferenceError> {
        let is_loopback = match gateway.host() {
            Some(Host::Ipv4(address)) => address == std::net::Ipv4Addr::LOCALHOST,
            Some(Host::Ipv6(address)) => address.is_loopback(),
            _ => false,
        };
        if gateway.scheme() != "http"
            || !is_loopback
            || !gateway.username().is_empty()
            || gateway.password().is_some()
            || gateway.query().is_some()
            || gateway.fragment().is_some()
        {
            return Err(InferenceError::InvalidRequest(
                "Claude Agent requires a local Galaris gateway.",
            ));
        }
        if !binary.is_absolute()
            || !workspace_root.is_absolute()
            || wire_model.trim().is_empty()
            || wire_model.contains('\0')
            || grant.llm_id <= 0
            || grant.credential.is_empty()
            || !grant.credential.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(InferenceError::InvalidRequest(
                "Invalid Claude Agent configuration.",
            ));
        }
        Ok(Self {
            binary,
            workspace_root,
            gateway,
            wire_model,
            grant,
            session: None,
            mounted_tools: None,
            steering: None,
            chat_image: None,
        })
    }

    pub(crate) fn retain_text_session(
        mut self,
        resume: Option<TextSession>,
        receipt: SessionReceipt,
    ) -> Self {
        let id = resume
            .as_ref()
            .map_or_else(Uuid::new_v4, |session| session.id);
        self.session = Some(SessionConfig {
            id,
            resume: resume.map(SessionResume::Retained),
            receipt: Some(receipt),
        });
        self
    }

    pub(crate) fn with_steering(mut self, steering: SteeringSignal) -> Self {
        self.steering = Some(steering);
        self.session.get_or_insert_with(|| SessionConfig {
            id: Uuid::new_v4(),
            resume: None,
            receipt: None,
        });
        self
    }

    pub(crate) fn with_chat_image(mut self, image: ClaudeInputImage) -> Self {
        self.chat_image = Some(image);
        self
    }

    pub(crate) fn resume_tool_session(
        mut self,
        continuation: ToolContinuation,
        receipt: SessionReceipt,
    ) -> Self {
        self.session = Some(SessionConfig {
            id: continuation.id,
            resume: Some(SessionResume::Approval(continuation)),
            receipt: Some(receipt),
        });
        self
    }

    pub(crate) fn mount_directory_reads(
        mut self,
        list: Option<DeepTeamDirectory>,
        members: Option<DeepTeamDirectory>,
        agents: Option<DeepTeamDirectory>,
    ) -> Self {
        self.mounted_tools = Some(tools::MountedTools::Enabled {
            list,
            members,
            agents,
        });
        self
    }

    /// Compose the callback that parks a live Ask grant for human decision.
    pub(crate) fn mount_team_directory_proposals(mut self, proposal: DirectoryProposal) -> Self {
        self.mounted_tools = Some(tools::MountedTools::Propose(proposal));
        self
    }
}

pub(crate) struct ClaudeDriver {
    config: Arc<ClaudeConfig>,
}

impl ClaudeDriver {
    pub(crate) fn new(config: ClaudeConfig) -> Self {
        Self {
            config: Arc::new(config),
        }
    }
}

impl InferenceDriver for ClaudeDriver {
    fn stream(&self, mut request: InferenceRequest) -> DriverStream {
        let config = Arc::clone(&self.config);
        Box::pin(try_stream! {
            let prefix = match request.origin {
                InferenceOrigin::Work { .. } => "galaris-work-v1.",
                InferenceOrigin::Deep { .. } => "galaris-deep-v1.",
                _ => Err(InferenceError::Forbidden)?,
            };
            if request.run_id != config.grant.run_id
                || request.llm_id != config.grant.llm_id
                || config.grant.credential.strip_prefix(prefix).is_none_or(str::is_empty)
            {
                Err(InferenceError::Forbidden)?;
            }
            let directory = config.mounted_tools.as_ref();
            if config.chat_image.is_some()
                && (!matches!(request.origin, InferenceOrigin::Deep { .. })
                    || config.session.as_ref().is_some_and(|session| {
                        session.resume.is_some() || session.receipt.is_some()
                    })
                    || directory.is_some())
            {
                Err(InferenceError::Forbidden)?;
            }
            if config.steering.is_some()
                && (!matches!(request.origin, InferenceOrigin::Deep { .. }) || config.session.is_none())
            {
                Err(InferenceError::Forbidden)?;
            }
            if directory.is_some_and(|directory| {
                !directory.permits(&request, config.session.is_some())
            }) {
                Err(InferenceError::Forbidden)?;
            }
            // Mounted tools also validate the effort against their claim.
            // Only the signed gateway origin carries it to the provider.
            request.parameters.additional.remove("reasoning_effort");
            if !matches!(request.output, Output::Text)
                || request.parameters.temperature.is_some()
                || request.parameters.top_p.is_some()
                || request.parameters.max_output_tokens.is_some()
                || !request.parameters.additional.is_empty()
            {
                Err(InferenceError::InvalidRequest(
                    "Claude Agent accepts text turns with the admitted model settings.",
                ))?;
            }
            let prompt = user_prompt(&request, config.chat_image.as_ref())?;
            let workspace = Workspace::new(&config.workspace_root, &request.system_prompt)?;
            if let Some(session) = &config.session {
                if !matches!(request.origin, InferenceOrigin::Deep { .. }) {
                    Err(InferenceError::Forbidden)?;
                }
                if let Some(resume) = &session.resume {
                    resume.restore(&workspace.0)?;
                }
            }
            let mut process = RunningClaude::spawn(&config, &workspace)?;
            let mut input = process.child.stdin.take().ok_or(InferenceError::Protocol(
                "Claude Agent input is unavailable.",
            ))?;
            let mut output = FrameReader::new(BufReader::new(
                process.child.stdout.take().ok_or(InferenceError::Protocol(
                    "Claude Agent output is unavailable.",
                ))?,
            ));
            let historical = config.session.as_ref().and_then(|session| session.resume.as_ref())
                .map(SessionResume::tool_ids).transpose()?.unwrap_or_default();
            let mut callbacks = tools::ToolCallbacks::with_history(historical.into_iter());
            initialize(&mut input, &mut output, directory, &mut callbacks).await?;
            send_frame(&mut input, &prompt).await?;

            let allowed_tools = directory.map_or(DirectoryReads::NONE.into(), tools::MountedTools::allowed);
            let guarded = directory.is_some();
            let mut trace = ClaudeTrace::new(
                request.run_id, allowed_tools.clone(), config.session.is_some(), guarded,
            );
            let transcript = config.session.as_ref().map(|session| (workspace.0.as_path(), session.id));
            let mut interrupt = steering::Interrupt::new(config.steering.clone());
            loop {
                let frame = interrupt.next_frame(&mut input, &mut output).await?;
                let Some(frame) = frame else {
                    process.report_exit(config.grant.run_id).await;
                    Err(InferenceError::Protocol("Claude Agent closed its stream without a result."))?;
                    break;
                };
                match frame["type"].as_str() {
                    Some("control_response") => interrupt.observe_acknowledgement(&frame),
                    Some("control_request") if interrupt.blocks_callbacks() => {
                        refuse_callback(&mut input, &frame).await?;
                    }
                    Some("control_request") => {
                        if let Some(directory) = directory {
                            let live = transcript.map(|(workspace, id)| (workspace, id, &mut process));
                            match callbacks.respond(&mut input, &frame, directory, true, live).await? {
                                tools::CallbackOutcome::Continue(Some(message)) => yield DriverEvent::Message(message),
                                tools::CallbackOutcome::Continue(None) => {}
                                tools::CallbackOutcome::Failed(error) => Err(error)?,
                                tools::CallbackOutcome::Parked => {
                                    drop(input);
                                    process.terminate();
                                    Err(InferenceError::Unavailable("Claude Deep is waiting for tool approval."))?;
                                    break;
                                }
                            }
                        } else {
                            refuse_callback(&mut input, &frame).await?;
                        }
                    }
                    Some("stream_event") => {
                        if let Some(message) = trace.partial(&frame)? {
                            yield DriverEvent::Message(message);
                        }
                    }
                    Some("assistant") if wire::requests_unadmitted_tools(&frame, &allowed_tools, guarded) => {
                        Err(InferenceError::Protocol("Claude Agent attempted an unadmitted tool call."))?;
                    }
                    Some("result") => {
                        if let Some(session) = &config.session
                            && interrupt.confirm_terminal(&frame, session.id)
                        {
                            process.terminate();
                            Err(InferenceError::Cancelled)?;
                        }
                        let result = trace.terminal(&frame).map(|mut completion| {
                            completion.usage.tool_calls = callbacks.recorded;
                            completion
                        });
                        drop(input);
                        if let Some(session) = &config.session {
                            let returned = frame["session_id"].as_str().and_then(|id| Uuid::parse_str(id).ok());
                            if result.is_ok() && session.resume.is_some() && returned != Some(session.id) {
                                Err(InferenceError::Protocol("Claude Agent did not continue the admitted session."))?;
                            }
                            if let Some(receipt) = &session.receipt
                                && returned == Some(session.id)
                                && result.as_ref().is_ok_and(|completion| !completion.text.trim().is_empty())
                            {
                                process.wait_for_transcript(&mut output).await;
                                if let Ok(tape) = TextSession::capture(&workspace.0, session.id) {
                                    receipt.record(tape);
                                }
                            }
                        }
                        process.terminate();
                        for message in trace.finish() {
                            yield DriverEvent::Message(message);
                        }
                        yield DriverEvent::Completed(result?);
                        break;
                    }
                    _ => {}
                }
            }
        })
    }
}

async fn initialize<R: tokio::io::AsyncBufRead + Unpin>(
    input: &mut ChildStdin,
    output: &mut FrameReader<R>,
    directory: Option<&tools::MountedTools>,
    callbacks: &mut tools::ToolCallbacks,
) -> Result<(), InferenceError> {
    send_frame(
        input,
        &json!({
            "type": "control_request",
            "request_id": INITIALIZE_ID,
            "request": {"subtype": "initialize", "hooks": directory.map(|_| tools::hooks())}
        }),
    )
    .await?;
    while let Some(frame) = output.read().await? {
        match frame["type"].as_str() {
            Some("control_response") if frame["response"]["request_id"] == INITIALIZE_ID => {
                let info = &frame["response"]["response"];
                if frame["response"]["subtype"] == "success"
                    && (directory.is_none()
                        || (info["hook_on_failure_supported"] == true
                            && info["hooks_applied"] != false))
                {
                    return Ok(());
                }
                break;
            }
            Some("control_request") => {
                if let Some(directory) = directory {
                    callbacks
                        .respond(input, &frame, directory, false, None)
                        .await?;
                } else {
                    refuse_callback(input, &frame).await?;
                }
            }
            Some("result" | "stream_event") => break,
            _ => {}
        }
    }
    Err(InferenceError::Protocol(
        "Claude Agent rejected guarded initialization.",
    ))
}

async fn refuse_callback(input: &mut ChildStdin, frame: &Value) -> Result<(), InferenceError> {
    let id = frame["request_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or(InferenceError::Protocol(
            "Claude Agent returned an invalid callback identifier.",
        ))?;
    send_frame(
        input,
        &json!({
            "type": "control_response",
            "response": {
                "subtype": "error",
                "request_id": id,
                "error": "Galaris did not admit this action."
            }
        }),
    )
    .await.map_err(Into::into)
}

struct Workspace(PathBuf);

pub(super) fn usable_workspace_root(root: &Path) -> bool {
    if std::fs::symlink_metadata(root).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        // A deployment may recreate its ephemeral filesystem at startup.
        // Check the final owner and mode even when another worker won creation.
        let _ = DirBuilder::new().mode(0o700).recursive(true).create(root);
    }
    std::fs::symlink_metadata(root).is_ok_and(|metadata| {
        // SAFETY: geteuid has no preconditions and returns this process's UID.
        metadata.is_dir()
            && metadata.mode() & 0o077 == 0
            && metadata.mode() & 0o300 == 0o300
            && metadata.uid() == unsafe { libc::geteuid() }
    })
}

impl Workspace {
    fn new(root: &Path, system_prompt: &str) -> Result<Self, InferenceError> {
        let unavailable = || InferenceError::Unavailable("Claude Agent workspace is unavailable.");
        // The configured parent is provisioned for the backend's own user.
        if !usable_workspace_root(root) {
            return Err(unavailable());
        }
        let path = root.join(format!("claude-turn-{}", Uuid::new_v4()));
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| unavailable())?;
        let workspace = Self(path);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(workspace.prompt_file())
            .map_err(|_| unavailable())?;
        file.write_all(system_prompt.as_bytes())
            .map_err(|_| unavailable())?;
        Ok(workspace)
    }

    fn prompt_file(&self) -> PathBuf {
        self.0.join("system-prompt.md")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != ErrorKind::NotFound
        {
            tracing::warn!(
                errno = error.raw_os_error(),
                "Claude Agent workspace cleanup failed"
            );
        }
    }
}

struct RunningClaude {
    child: Child,
    process_group: Option<i32>,
    stderr_task: JoinHandle<usize>,
}

impl RunningClaude {
    fn spawn(config: &ClaudeConfig, workspace: &Workspace) -> Result<Self, InferenceError> {
        let mut command = Command::new(&config.binary);
        command
            .args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--system-prompt-snapshot",
                "off",
                "--permission-mode",
                "dontAsk",
                "--tools",
                "",
                "--strict-mcp-config",
                "--mcp-config",
                if config.mounted_tools.is_some() {
                    tools::MCP_CONFIG
                } else {
                    r#"{"mcpServers":{}}"#
                },
                "--setting-sources=",
            ])
            .arg(format!(
                "--max-turns={}",
                config
                    .mounted_tools
                    .as_ref()
                    .map_or(1, tools::MountedTools::request_limit)
            ))
            .arg(format!("--model={}", config.wire_model))
            .arg("--system-prompt-file")
            .arg(workspace.prompt_file())
            .current_dir(&workspace.0)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("HOME", &workspace.0)
            .env("TMPDIR", &workspace.0)
            .env("CLAUDE_CONFIG_DIR", &workspace.0)
            .env("CLAUDE_CODE_ENTRYPOINT", "sdk-py")
            .env("CLAUDE_AGENT_SDK_VERSION", SDK_VERSION)
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .env("ENABLE_TOOL_SEARCH", "false")
            .env("ANTHROPIC_BASE_URL", config.gateway.as_str())
            .env("ANTHROPIC_API_KEY", &config.grant.credential)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);

        if let Some(directory) = &config.mounted_tools {
            let names = directory.allowed().wire_names().join(",");
            command.arg(format!("--allowedTools={names}"));
        }

        match &config.session {
            Some(SessionConfig {
                id,
                resume: Some(_),
                ..
            }) => {
                command.arg("--resume").arg(id.to_string());
            }
            Some(SessionConfig {
                id,
                resume: None,
                receipt,
            }) => {
                command.arg("--session-id").arg(id.to_string());
                if receipt.is_none() {
                    command.arg("--no-session-persistence");
                }
            }
            None => {
                command.arg("--no-session-persistence");
            }
        }

        let parent = std::process::id() as libc::pid_t;
        // SAFETY: The child only performs async-signal-safe process operations
        // before exec. Verify the parent after setting the death signal.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(
                    libc::PR_SET_PDEATHSIG,
                    libc::SIGKILL as libc::c_ulong,
                    0,
                    0,
                    0,
                ) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|error| {
            tracing::warn!(
                run_id = %config.grant.run_id,
                errno = error.raw_os_error(),
                "Claude Agent launch failed"
            );
            InferenceError::Unavailable("Claude Agent could not be started.")
        })?;
        let process_group = child.id().and_then(|id| i32::try_from(id).ok());
        let stderr = child.stderr.take().ok_or(InferenceError::Protocol(
            "Claude Agent diagnostics are unavailable.",
        ))?;
        Ok(Self {
            child,
            process_group,
            stderr_task: tokio::spawn(drain_stderr(stderr)),
        })
    }

    async fn report_exit(&mut self, run_id: Uuid) {
        // Stdout has closed without a terminal frame. Collect only available
        // diagnostics and let Drop retire a child that is still running.
        let status = self.child.try_wait().ok().flatten();
        if status.is_some() {
            self.process_group = None;
        }
        let stderr_lines = if self.stderr_task.is_finished() {
            (&mut self.stderr_task).await.ok()
        } else {
            None
        };
        tracing::warn!(
            %run_id,
            exit_code = status.as_ref().and_then(std::process::ExitStatus::code),
            signal = status.as_ref().and_then(ExitStatusExt::signal),
            stderr_lines,
            "Claude Agent exited before its terminal result"
        );
    }

    fn terminate(&mut self) {
        if let Some(group) = self.process_group.take() {
            // SAFETY: Only target the process group created for this child.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }

    async fn wait_for_transcript(
        &mut self,
        output: &mut FrameReader<impl tokio::io::AsyncBufRead + Unpin>,
    ) {
        // The SDK flushes the transcript on shutdown. Keep draining its pipe
        // while waiting so trailing diagnostics cannot prevent that flush.
        let status = tokio::select! {
            result = self.child.wait() => result,
            _ = output.drain() => self.child.wait().await,
        };
        if status.is_ok() {
            self.process_group = None;
        }
    }
}

impl Drop for RunningClaude {
    fn drop(&mut self) {
        self.terminate();
        self.stderr_task.abort();
    }
}

async fn drain_stderr(mut stderr: ChildStderr) -> usize {
    let mut buffer = [0; 2048];
    let mut lines = 0usize;
    while let Ok(count) = stderr.read(&mut buffer).await {
        if count == 0 {
            break;
        }
        lines = lines.saturating_add(
            buffer[..count]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count(),
        );
    }
    lines
}

#[cfg(test)]
mod tests;

pub(crate) const MODULE: crate::modules::Module = crate::modules::Module::new("bridge.claude_agent");
