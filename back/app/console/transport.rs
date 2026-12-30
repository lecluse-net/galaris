//! Pinned Console account diagnostics and administrative probes.

use serde::Serialize;
use ssh2::{ExtendedData, OpenFlags, OpenType, Session};
use std::{
    io::{Read, Write},
    path::Path,
};
use uuid::Uuid;

use crate::{app::connection::runtime::ConnectionValues, core::params::crypto::Encryption};

use super::{
    native::{self, Installation},
    sftp::{self, ConsoleCredentials, ReadError},
};

const COMMANDS: &[&str] = &["git", "python3", "bash", "rsync", "curl", "jq"];
const COMMAND_PROBE: &str = "for tool in git python3 bash rsync curl jq; do command -v \"$tool\" >/dev/null 2>&1 && printf '%s\\n' \"$tool\"; done; :";

#[derive(Serialize, Default)]
pub(super) struct ConsoleStatus {
    reachable: bool,
    authenticated: bool,
    host_key_verified: bool,
    home: String,
    home_writable: bool,
    sftp_available: bool,
    galaris_exec_available: bool,
    operation_recovery_available: bool,
    mode: &'static str,
    detected_commands: Vec<String>,
    error: &'static str,
}

impl ConsoleStatus {
    pub(super) fn recovery_ready(&self) -> bool {
        self.operation_recovery_available
    }

    pub(super) fn healthy(&self) -> bool {
        self.connected() && self.home_writable
    }

    pub(super) fn connected(&self) -> bool {
        self.reachable && self.authenticated && self.host_key_verified && self.sftp_available
    }
}

pub(super) fn credentials(
    values: &ConnectionValues,
    encryption: Option<&Encryption>,
) -> Result<ConsoleCredentials, &'static str> {
    let required = |field, message| {
        values
            .effective_value(field, encryption)?
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .ok_or(message)
    };
    let port = values
        .effective_value("port", encryption)?
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| (1.0..=65_535.0).contains(value))
                .map(|value| value as u16)
                .ok_or("Console port must be between 1 and 65535")
        })
        .transpose()?
        .unwrap_or(22);
    let connect_timeout = values
        .effective_value("connect_timeout_s", encryption)?
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| *value > 0.0)
                .and_then(|seconds| std::time::Duration::try_from_secs_f64(seconds).ok())
                .ok_or("Invalid Console connection timeout")
        })
        .transpose()?;
    Ok(ConsoleCredentials {
        connect_timeout,
        host: required("host", "Missing Console parameter: host")?,
        port,
        username: required("username", "Missing Console parameter: username")?,
        private_key: required("private_key", "Missing Console parameter: private_key")?,
        passphrase: values.effective_value("private_key_passphrase", encryption)?,
        known_host_key: required(
            "known_host_key",
            "Missing Console parameter: known_host_key",
        )?,
    })
}

/// Read a fixed remote probe. Output is intentionally not included
/// in errors. Callers must never substitute an untrusted shell fragment.
pub(crate) fn fixed_command(
    session: &Session,
    deadline: sftp::Deadline,
    command: &str,
) -> Result<(i32, String), ReadError> {
    sftp::set_timeout(session, deadline)?;
    let mut channel = session
        .channel_session()
        .map_err(|error| sftp::transport_error(&error))?;
    channel
        .handle_extended_data(ExtendedData::Merge)
        .map_err(|error| sftp::transport_error(&error))?;
    channel
        .exec(command)
        .map_err(|error| sftp::transport_error(&error))?;
    channel
        .send_eof()
        .map_err(|error| sftp::transport_error(&error))?;
    let mut bytes = Vec::new();
    (&mut channel)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Transport)?;
    channel
        .wait_close()
        .map_err(|error| sftp::transport_error(&error))?;
    let status = channel
        .exit_status()
        .map_err(|error| sftp::transport_error(&error))?;
    let output = String::from_utf8(bytes).map_err(|_| ReadError::InvalidText)?;
    Ok((status, output))
}

pub(super) fn probe_helper(
    session: &Session,
    deadline: sftp::Deadline,
) -> Result<Option<(String, &'static str)>, ReadError> {
    // Both names are fixed. No path returned by the remote shell is executed.
    let mut observed = None;
    for (probe, executable) in [
        ("test -x \"$HOME/.galaris/bin/galaris-exec\" && \"$HOME/.galaris/bin/galaris-exec\" --version", "\"$HOME/.galaris/bin/galaris-exec\""),
        ("command -v galaris-exec >/dev/null 2>&1 && galaris-exec --version", "galaris-exec"),
    ] {
        let (exit, value) = fixed_command(session, deadline, probe)?;
        if exit == 0
            && let Some(version) = value.trim().strip_prefix("galaris-exec ")
            && !version.is_empty()
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        {
            if version == "2" {
                return Ok(Some((version.to_owned(), executable)));
            }
            observed.get_or_insert_with(|| (version.to_owned(), executable));
        }
    }
    Ok(observed)
}

pub(crate) async fn helper_version(
    credentials: ConsoleCredentials,
    active: Option<Installation>,
) -> Result<Option<String>, ReadError> {
    sftp::with_session(credentials, move |session, deadline| {
        if let Some(key) = active {
            let sftp = session
                .sftp()
                .map_err(|error| sftp::transport_error(&error))?;
            let home = sftp::home(session, &sftp, deadline)?;
            native::verify_active(&key, session, &sftp, &home, deadline)?;
            Ok(Some("3".into()))
        } else {
            Ok(probe_helper(session, deadline)?.map(|(version, _)| version))
        }
    })
    .await
}

pub(super) async fn status(
    credentials: ConsoleCredentials,
    active: Option<Installation>,
) -> ConsoleStatus {
    let result = sftp::with_session(credentials, move |session, deadline| {
        let sftp = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp
            .realpath(Path::new("."))
            .map_err(|error| sftp::transport_error(&error))?;
        let test = home.join(format!(".galaris-write-test-{}", Uuid::new_v4().simple()));
        sftp::set_timeout(session, deadline)?;
        let file = sftp
            .open_mode(
                &test,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUSIVE,
                0o600,
                OpenType::File,
            )
            .map_err(|error| sftp::transport_error(&error))?;
        let mut file = file;
        let written = file.write_all(b"ok").is_ok();
        let closed = file.close().is_ok();
        let removed = sftp.unlink(&test).is_ok();
        if !(written && closed && removed) {
            return Err(ReadError::Transport);
        }
        let (exit, tool_list) = fixed_command(session, deadline, COMMAND_PROBE)?;
        let detected_commands = if exit == 0 {
            tool_list
                .lines()
                .filter(|tool| COMMANDS.contains(tool))
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        let version = if let Some(key) = &active {
            let verified_home = sftp::home(session, &sftp, deadline)?;
            native::verify_active(key, session, &sftp, &verified_home, deadline)?;
            Some("3".into())
        } else {
            probe_helper(session, deadline)?.map(|(version, _)| version)
        };
        Ok(ConsoleStatus {
            reachable: true,
            authenticated: true,
            host_key_verified: true,
            home: home.to_str().ok_or(ReadError::InvalidText)?.to_owned(),
            home_writable: true,
            sftp_available: true,
            galaris_exec_available: version.is_some(),
            // Version 3 is recoverable only after a signed status check.
            operation_recovery_available: active.is_some() || version.as_deref() == Some("2"),
            mode: if version.is_some() {
                "enhanced"
            } else {
                "standard"
            },
            detected_commands,
            error: "",
        })
    })
    .await;
    result.unwrap_or_else(|error| {
        tracing::debug!(?error, "Pinned SSH Console diagnostic failed");
        ConsoleStatus {
            mode: "standard",
            error: match error {
                ReadError::HostKeyMismatch => "SSH host key did not match the configured pin",
                ReadError::Authentication => "SSH public-key authentication failed",
                ReadError::InvalidConfiguration => "Invalid SSH Console configuration",
                ReadError::Busy | ReadError::Timeout => "SSH Console test timed out or is busy",
                _ => "The SSH Console could not complete its test",
            },
            ..ConsoleStatus::default()
        }
    })
}
