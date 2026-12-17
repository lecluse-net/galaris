//! Command execution owns a pinned SSH snapshot, never a database transaction.
//! Launch IDs are allocated by the effect journal. A control targets an earlier
//! launch in that same journal and its Work is checked again on the SSH host.

use super::{BoundConsole, ConsoleError, sftp};
use crate::{
    app::{
        console::{native, transport},
        harness::contracts::InferenceError,
        services::native_capabilities::console::Operation,
    },
    core::params::crypto::Encryption,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use ssh2::{Session, Sftp};
use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod standard;
#[cfg(test)]
mod tests;
use sftp::ReadError;

const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Console command or session arguments.");
const UNKNOWN: InferenceError = InferenceError::Unavailable(
    "SSH command outcome unknown. Inspect the original operation before retrying.",
);
const OUTPUT_LIMIT: usize = 32 * 1024;
// Two 32 KiB streams may contain JSON escapes for every byte.
const RECEIPT_LIMIT: usize = 512 * 1024;

#[derive(Clone)]
pub(crate) enum CommandRequest {
    Launch {
        command: String,
        cwd: String,
        wait: bool,
        timeout: Option<Duration>,
    },
    Poll {
        run: Uuid,
        cursor: u64,
    },
    Write {
        run: Uuid,
        data: String,
    },
    Stop {
        run: Uuid,
    },
}

impl CommandRequest {
    pub(crate) fn parse(op: Operation, input: &Value) -> Result<Self, InferenceError> {
        let args = input.as_object().ok_or(INVALID)?;
        let schema = op.schema();
        if args
            .keys()
            .any(|key| schema["properties"].get(key).is_none())
        {
            return Err(INVALID);
        }
        let text = |name: &str, limit: usize| {
            input[name]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= limit && !s.contains('\0'))
                .ok_or(INVALID)
        };
        let target = || {
            text("run_id", 36)?
                .parse::<Uuid>()
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or(INVALID)
        };
        Ok(match op {
            Operation::Exec | Operation::Start => {
                let command = text("command", OUTPUT_LIMIT)?;
                let cwd = if args.contains_key("cwd") {
                    text("cwd", 4096)?
                } else {
                    "."
                };
                if command.trim().is_empty()
                    || cwd.trim().is_empty()
                    || cwd.chars().any(char::is_control)
                    || cwd.contains('\\')
                    || Path::new(cwd)
                        .components()
                        .any(|part| part == Component::ParentDir)
                {
                    return Err(INVALID);
                }
                let timeout = match &input["timeout_s"] {
                    Value::Null => None,
                    value => Some(Duration::from_secs_f64(
                        value
                            .as_f64()
                            .filter(|t| (1.0..=86_400.0).contains(t))
                            .ok_or(INVALID)?,
                    )),
                };
                Self::Launch {
                    command: command.into(),
                    cwd: cwd.into(),
                    wait: op == Operation::Exec,
                    timeout,
                }
            }
            Operation::Poll => Self::Poll {
                run: target()?,
                cursor: match args.get("cursor") {
                    None => 0,
                    Some(value) => value.as_u64().ok_or(INVALID)?,
                },
            },
            // Nonblocking writes to a Linux FIFO are atomic up to PIPE_BUF.
            Operation::Write => Self::Write {
                run: target()?,
                data: text("data", 4096)?.into(),
            },
            Operation::Stop => Self::Stop { run: target()? },
        })
    }

    pub(crate) fn target(&self) -> Option<Uuid> {
        match self {
            Self::Launch { .. } => None,
            Self::Poll { run, .. } | Self::Write { run, .. } | Self::Stop { run } => Some(*run),
        }
    }
}

pub(crate) struct CommandPlan {
    account: BoundConsole,
    installation: Option<native::Installation>,
    work: Uuid,
    operation: Uuid,
    request: CommandRequest,
}

impl CommandPlan {
    pub(crate) async fn prepare(
        db: &mut PgConnection,
        key: &Encryption,
        agent: i32,
        connection: i32,
        work: Uuid,
        operation: Uuid,
        request: CommandRequest,
    ) -> Result<Self, InferenceError> {
        if work.is_nil() || operation.is_nil() {
            return Err(DENIED);
        }
        let account = BoundConsole::resolve(db, connection, agent, key)
            .await
            .map_err(|error| {
                if error == ConsoleError::Storage {
                    InferenceError::Storage
                } else {
                    DENIED
                }
            })?;
        let installation = native::active_in(db, connection, &account.credentials, Some(key))
            .await
            .map_err(|_| InferenceError::Storage)?;
        // A release belonging to a former host/pin must never turn a signed
        // command into a plain SSH command on the replacement machine.
        if installation.is_none() && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM console_exec_credentials WHERE connection_id=$1 AND phase='active')",
        ).bind(connection).fetch_one(db).await.map_err(|_| InferenceError::Storage)? {
            return Err(DENIED);
        }
        Ok(Self {
            account,
            installation,
            work,
            operation,
            request,
        })
    }

    pub(crate) async fn execute(
        self,
        shutdown: &CancellationToken,
    ) -> Result<Value, InferenceError> {
        let cancelled = shutdown.child_token();
        let _cancel_on_drop = cancelled.clone().drop_guard();
        let timeout = match self.request {
            CommandRequest::Launch {
                wait: true,
                timeout,
                ..
            } => timeout.unwrap_or(self.account.command_timeout),
            _ => Duration::ZERO,
        };
        let budget = self.account.connect_timeout + timeout + Duration::from_secs(12);
        let work = self.work;
        let operation = self.operation;
        let recover = self.request.target().is_none();
        let scope = native::scope(self.account.connection, &self.account.credentials);
        let result = sftp::with_session_for(self.account.credentials.clone(), budget, {
            let installation = self.installation;
            let request = self.request;
            move |session, deadline| {
                let client = session.sftp().map_err(|e| sftp::transport_error(&e))?;
                let home = sftp::home(session, &client, deadline)?;
                let helper = if let Some(key) = &installation {
                    Helper::Signed(key)
                } else if let Some((version, path)) = transport::probe_helper(session, deadline)?
                    && version == "2"
                {
                    Helper::Legacy(path)
                } else {
                    Helper::Standard
                };
                let remote = Remote {
                    session,
                    client,
                    home,
                    helper,
                    deadline,
                    cancelled,
                    work,
                };
                remote.execute(request, operation, timeout)
            }
        })
        .await;
        if shutdown.is_cancelled() {
            return Err(InferenceError::Cancelled);
        }
        match result {
            Ok(value) if value["status"] != "outcome_unknown" => Ok(value),
            Err(
                ReadError::HostKeyMismatch
                | ReadError::Authentication
                | ReadError::InvalidConfiguration,
            ) => Err(DENIED),
            _ => {
                // A failed reply is never permission to send the command again.
                // Recover a terminal receipt by SFTP only, even after a timeout.
                if recover
                    && let Ok(Some(receipt)) = self
                        .account
                        .recover_terminal(&scope, work, operation, 0)
                        .await
                {
                    return Ok(json!(receipt));
                }
                Err(UNKNOWN)
            }
        }
    }
}

enum Helper<'a> {
    Signed(&'a native::Installation),
    Legacy(&'static str),
    Standard,
}

struct Remote<'a> {
    session: &'a Session,
    client: Sftp,
    home: PathBuf,
    helper: Helper<'a>,
    deadline: Instant,
    cancelled: CancellationToken,
    work: Uuid,
}

fn rejection(reason: &'static str) -> Value {
    json!({"status":"rejected","failure_code":reason,"exit_code":null})
}

impl Remote<'_> {
    fn directory(&self, cwd: &str) -> Result<Option<PathBuf>, ReadError> {
        let relative = match cwd {
            "~" => ".",
            _ => cwd.strip_prefix("~/").unwrap_or(cwd),
        };
        let target = self.home.join(relative);
        if !target.starts_with(&self.home) {
            return Ok(None);
        }
        sftp::set_timeout(self.session, self.deadline)?;
        let real = match self.client.realpath(&target) {
            Ok(path) => path,
            Err(error) if sftp::missing(&error) => return Ok(None),
            Err(error) => return Err(sftp::transport_error(&error)),
        };
        if !real.starts_with(&self.home)
            || real
                .to_str()
                .is_none_or(|s| s.chars().any(char::is_control))
        {
            return Ok(None);
        }
        match self.client.stat(&real) {
            Ok(stat) => Ok(stat.is_dir().then_some(real)),
            Err(error) if sftp::missing(&error) => Ok(None),
            Err(error) => Err(sftp::transport_error(&error)),
        }
    }

    fn execute(
        &self,
        request: CommandRequest,
        operation: Uuid,
        timeout: Duration,
    ) -> Result<Value, ReadError> {
        if self.cancelled.is_cancelled() {
            return Err(ReadError::Timeout);
        }
        if let Some(run) = request.target() {
            if matches!(self.helper, Helper::Standard) {
                return Ok(rejection("enhanced_console_required"));
            }
            let state = super::receipts::owned_state(
                self.session,
                &self.client,
                self.deadline,
                &self.home,
                match self.helper {
                    Helper::Signed(key) => Some(key.directory(&self.home)),
                    _ => None,
                },
                self.work,
                run,
            )?;
            // Both helpers can launch a prepared intent on poll. A reader must
            // never turn a preparatory record into an execution authorization.
            if state == "prepared" && !matches!(request, CommandRequest::Stop { .. }) {
                return Ok(rejection("command_not_ready"));
            }
            if matches!(request, CommandRequest::Write { .. }) && state != "running" {
                return Ok(rejection("command_not_running"));
            }
        }
        match request {
            CommandRequest::Launch {
                command, cwd, wait, ..
            } => {
                let Some(path) = self.directory(&cwd)? else {
                    return Ok(rejection("cwd_unavailable"));
                };
                if matches!(self.helper, Helper::Standard) {
                    if !wait {
                        return Ok(rejection("enhanced_console_required"));
                    }
                    return self.standard(&path, &command, timeout);
                }
                let mut result = self.call(operation, Action::Start(&path, &command))?;
                let end = Instant::now() + timeout;
                while result["status"] == "running" {
                    if self.cancelled.is_cancelled() || wait && Instant::now() >= end {
                        result = self.call(operation, Action::Stop)?;
                        if result["status"] == "cancelled" {
                            result["status"] = json!("timed_out");
                        } else if result["status"] == "running" {
                            return Err(ReadError::Timeout);
                        }
                        break;
                    }
                    if !wait {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    result = match self.call(operation, Action::Poll(0)) {
                        // The async owner can be dropped while this blocking
                        // worker sleeps. Stop the accepted command on its
                        // original connection before releasing the slot.
                        Err(ReadError::Timeout) if self.cancelled.is_cancelled() => continue,
                        value => value?,
                    };
                }
                Ok(result)
            }
            CommandRequest::Poll { run, cursor } => self.call(run, Action::Poll(cursor)),
            CommandRequest::Write { run, data } => self.call(run, Action::Write(&data)),
            CommandRequest::Stop { run } => self.call(run, Action::Stop),
        }
    }
}

enum Action<'a> {
    Start(&'a Path, &'a str),
    Poll(u64),
    Write(&'a str),
    Stop,
}

#[derive(Deserialize, serde::Serialize)]
struct Reply {
    run_id: Uuid,
    status: String,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    duration_ms: u64,
    cwd: String,
    cursor: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_code: Option<String>,
}

impl Remote<'_> {
    fn call(&self, run: Uuid, action: Action<'_>) -> Result<Value, ReadError> {
        if self.cancelled.is_cancelled() && !matches!(action, Action::Stop) {
            return Err(ReadError::Timeout);
        }
        let deadline = self.deadline.min(Instant::now() + Duration::from_secs(8));
        sftp::set_timeout(self.session, deadline)?;
        let channel = match self.helper {
            Helper::Signed(key) => {
                let (name, data) = match action {
                    Action::Start(cwd, command) => (
                        "start",
                        json!({
                            "command":command,"cwd":cwd,"work":self.work,
                        })
                        .to_string()
                        .into_bytes(),
                    ),
                    Action::Poll(cursor) => ("poll", cursor.to_string().into_bytes()),
                    Action::Write(data) => ("write", data.as_bytes().to_vec()),
                    Action::Stop => ("stop", Vec::new()),
                };
                if data.len() > 70 * 1024 {
                    return Ok(rejection("command_too_large"));
                }
                key.authenticated_channel(
                    self.session,
                    &self.client,
                    &self.home,
                    deadline,
                    &key.executable(&self.home),
                    &["console", name, &run.to_string()],
                    &data,
                )?
            }
            Helper::Legacy(path) => {
                // The executable comes from a fixed allowlist. Neither the host
                // nor the run selector is ever accepted as a shell fragment.
                let command = match action {
                    Action::Start(cwd, command) => format!(
                        "{path} start --cwd {} --work-id {} --run-id {run} -- {}",
                        super::quote(cwd.to_str().ok_or(ReadError::InvalidText)?),
                        self.work,
                        super::quote(command)
                    ),
                    Action::Poll(cursor) => format!("{path} poll --run-id {run} --cursor {cursor}"),
                    Action::Write(_) => format!("{path} write --run-id {run}"),
                    Action::Stop => format!("{path} stop --run-id {run}"),
                };
                let mut channel = self
                    .session
                    .channel_session()
                    .map_err(|e| sftp::transport_error(&e))?;
                channel
                    .handle_extended_data(ssh2::ExtendedData::Merge)
                    .map_err(|e| sftp::transport_error(&e))?;
                channel
                    .exec(&command)
                    .map_err(|e| sftp::transport_error(&e))?;
                if let Action::Write(data) = action {
                    channel
                        .write_all(data.as_bytes())
                        .map_err(|_| ReadError::Transport)?;
                }
                channel
            }
            Helper::Standard => return Err(ReadError::InvalidConfiguration),
        };
        self.session.set_timeout(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .max(1) as u32,
        );
        let (exit, bytes) = native::Installation::bounded_receipt(channel, RECEIPT_LIMIT)?;
        if exit != 0 {
            return Err(ReadError::Transport);
        }
        let reply: Reply = serde_json::from_slice(&bytes).map_err(|_| ReadError::InvalidText)?;
        if reply.run_id != run
            || !matches!(
                reply.status.as_str(),
                "running" | "completed" | "failed" | "cancelled" | "outcome_unknown"
            )
            || (reply.status == "completed" && reply.exit_code != Some(0))
            || reply.stdout.len() > OUTPUT_LIMIT * 3
            || reply.stderr.len() > OUTPUT_LIMIT * 3
            || reply.cwd != "." && (!sftp::valid_relative(&reply.cwd) || reply.cwd.starts_with('/'))
            || reply
                .failure_code
                .as_deref()
                .is_some_and(|code| code != "cwd_not_found")
        {
            return Err(ReadError::InvalidText);
        }
        let mut value = json!(reply);
        value["files"] = json!([]);
        Ok(value)
    }
}
