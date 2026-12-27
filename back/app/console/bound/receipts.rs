//! Recover terminal receipts without asking the helper to poll or dispatch.
//!
//! The native helper's poll can launch a prepared operation. A recovery read
//! therefore opens only retained metadata and output, never a command channel.

use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use serde::{Deserialize, Serialize};
use ssh2::{Session, Sftp};
use uuid::Uuid;

use super::super::{native, sftp::ReadError};
use super::{BoundConsole, ConsoleError, sftp};

const OUTPUT_CHUNK: u64 = 32 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TerminalState {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Serialize)]
pub(crate) struct RecoveredRun {
    pub(crate) run_id: Uuid,
    pub(crate) status: TerminalState,
    pub(crate) exit_code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) stdout_truncated: bool,
    pub(crate) stderr_truncated: bool,
    pub(crate) duration_ms: u64,
    pub(crate) cwd: String,
    pub(crate) cursor: u64,
}

#[derive(Deserialize)]
struct NativeRecord {
    request: NativeRequest,
    state: String,
    started_ms: u64,
    finished_ms: Option<u64>,
    exit_code: Option<i32>,
}

#[derive(Deserialize)]
struct NativeRequest {
    cwd: String,
    #[serde(alias = "task")]
    work: Option<Uuid>,
}

#[derive(Deserialize)]
struct LegacyRecord {
    run_id: Uuid,
    #[serde(alias = "task_id")]
    work_id: Option<Uuid>,
    cwd_relative: String,
    state: Option<String>,
    started_at: f64,
    finished_at: Option<f64>,
    exit_code: Option<i32>,
}

impl BoundConsole {
    /// Operation identity and scope come from the already-authorized Work
    /// context. Neither can be sourced from a model-supplied lookup alone.
    pub(crate) async fn recover_terminal(
        &self,
        scope: &str,
        work: Uuid,
        operation: Uuid,
        cursor: u64,
    ) -> Result<Option<RecoveredRun>, ConsoleError> {
        let expected = native::scope(self.connection, &self.credentials);
        if expected != scope {
            return Err(ConsoleError::Changed);
        }
        let release_directory = expected[..32].to_owned();
        sftp::with_session(self.credentials.clone(), move |session, deadline| {
            let client = session
                .sftp()
                .map_err(|error| sftp::transport_error(&error))?;
            let home = sftp::home(session, &client, deadline)?;
            let scoped = format!(".galaris/exec/{release_directory}/operations/{operation}");
            let record = format!("{scoped}/record.json");
            if let Some(raw) =
                sftp::read_exact_text(session, &client, &record, usize::MAX, deadline)?
            {
                let payload: NativeRecord =
                    serde_json::from_str(&raw).map_err(|_| ReadError::InvalidText)?;
                if payload.request.work != Some(work) {
                    return Err(ReadError::Changed);
                }
                let Some(status) = terminal(&payload.state) else {
                    return Ok(None);
                };
                let cwd = relative_directory(&home, &payload.request.cwd)?;
                let elapsed = payload
                    .finished_ms
                    .ok_or(ReadError::Changed)?
                    .saturating_sub(payload.started_ms);
                return collect(
                    session,
                    &client,
                    &home,
                    &scoped,
                    operation,
                    status,
                    payload.exit_code,
                    &cwd,
                    elapsed,
                    cursor,
                    deadline,
                )
                .map(Some);
            }
            let legacy = format!(".galaris/sessions/{operation}");
            let Some(raw) = sftp::read_exact_text(
                session,
                &client,
                &format!("{legacy}/metadata.json"),
                usize::MAX,
                deadline,
            )?
            else {
                return Ok(None);
            };
            let payload: LegacyRecord =
                serde_json::from_str(&raw).map_err(|_| ReadError::InvalidText)?;
            if payload.run_id != operation || payload.work_id != Some(work) {
                return Err(ReadError::Changed);
            }
            let Some(status) = payload.state.as_deref().and_then(terminal) else {
                return Ok(None);
            };
            let cwd = relative_directory(&home, &payload.cwd_relative)?;
            let elapsed = ((payload.finished_at.ok_or(ReadError::Changed)? - payload.started_at)
                .max(0.0)
                * 1000.0) as u64;
            collect(
                session,
                &client,
                &home,
                &legacy,
                operation,
                status,
                payload.exit_code,
                &cwd,
                elapsed,
                cursor,
                deadline,
            )
            .map(Some)
        })
        .await
        .map_err(|error| match error {
            ReadError::Changed | ReadError::UnsafePath => ConsoleError::Changed,
            _ => ConsoleError::Transport,
        })
    }
}

/// A session control must match both the receipt layout of the selected
/// helper and the Work. Never fall back to another installation for a write.
pub(super) fn owned_state(
    session: &Session,
    client: &Sftp,
    deadline: sftp::Deadline,
    home: &Path,
    installation: Option<std::path::PathBuf>,
    work: Uuid,
    operation: Uuid,
) -> Result<String, ReadError> {
    let (path, name) = match &installation {
        Some(dir) => (dir.join("operations"), "record.json"),
        None => (home.join(".galaris/sessions"), "metadata.json"),
    };
    let path = path.join(operation.to_string());
    private_directory(session, client, home, &path, deadline)?;
    let record = path.join(name);
    let relative = record
        .strip_prefix(home)
        .ok()
        .and_then(Path::to_str)
        .ok_or(ReadError::Changed)?;
    let raw = match sftp::read_exact_text(session, client, relative, usize::MAX, deadline) {
        // The helper publishes each transition by an atomic rename.
        Err(ReadError::Changed) => {
            sftp::read_exact_text(session, client, relative, usize::MAX, deadline)
        }
        value => value,
    }?
    .ok_or(ReadError::Changed)?;
    let state = if installation.is_some() {
        let payload: NativeRecord =
            serde_json::from_str(&raw).map_err(|_| ReadError::InvalidText)?;
        if payload.request.work != Some(work) {
            return Err(ReadError::Changed);
        }
        payload.state
    } else {
        let payload: LegacyRecord =
            serde_json::from_str(&raw).map_err(|_| ReadError::InvalidText)?;
        if payload.work_id != Some(work) || payload.run_id != operation {
            return Err(ReadError::Changed);
        }
        payload.state.ok_or(ReadError::Changed)?
    };
    if terminal(&state).is_none() && !matches!(state.as_str(), "prepared" | "running") {
        return Err(ReadError::Changed);
    }
    Ok(state)
}

fn terminal(value: &str) -> Option<TerminalState> {
    Some(match value {
        "completed" => TerminalState::Completed,
        "failed" => TerminalState::Failed,
        "cancelled" => TerminalState::Cancelled,
        _ => return None,
    })
}

pub(super) fn relative_directory(home: &Path, cwd: &str) -> Result<String, ReadError> {
    let normalized = cwd.replace('\\', "/");
    let path = Path::new(&normalized);
    let path = if path.is_absolute() {
        path.strip_prefix(home).map_err(|_| ReadError::Changed)?
    } else {
        path
    };
    if normalized.contains('\0')
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(ReadError::Changed);
    }
    let path = path.to_str().ok_or(ReadError::InvalidText)?;
    Ok(if path.is_empty() { "." } else { path }.to_owned())
}

fn private_directory(
    session: &Session,
    client: &Sftp,
    home: &Path,
    path: &Path,
    deadline: sftp::Deadline,
) -> Result<u32, ReadError> {
    sftp::set_timeout(session, deadline)?;
    let home_uid = client
        .stat(home)
        .map_err(|error| sftp::transport_error(&error))?
        .uid
        .ok_or(ReadError::UnsafePath)?;
    let dir = client
        .lstat(path)
        .map_err(|error| sftp::transport_error(&error))?;
    if !dir.is_dir() || dir.uid != Some(home_uid) || dir.perm.is_none_or(|mode| mode & 0o077 != 0) {
        return Err(ReadError::UnsafePath);
    }
    sftp::check_realpath(session, client, path, deadline)?;
    Ok(home_uid)
}

#[allow(clippy::too_many_arguments)]
fn collect(
    session: &Session,
    client: &Sftp,
    home: &Path,
    directory: &str,
    run_id: Uuid,
    status: TerminalState,
    exit_code: Option<i32>,
    cwd: &str,
    duration_ms: u64,
    cursor: u64,
    deadline: sftp::Deadline,
) -> Result<RecoveredRun, ReadError> {
    let path = home.join(directory);
    let home_uid = private_directory(session, client, home, &path, deadline)?;
    let (stdout, out_offset, stdout_truncated) = output(
        session,
        client,
        &path.join("stdout"),
        home_uid,
        cursor >> 32,
        deadline,
    )?;
    let (stderr, err_offset, stderr_truncated) = output(
        session,
        client,
        &path.join("stderr"),
        home_uid,
        cursor & u64::from(u32::MAX),
        deadline,
    )?;
    Ok(RecoveredRun {
        run_id,
        status,
        exit_code,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
        duration_ms,
        cwd: cwd.into(),
        cursor: (out_offset << 32) | err_offset,
    })
}

fn output(
    session: &Session,
    client: &Sftp,
    path: &Path,
    uid: u32,
    offset: u64,
    deadline: sftp::Deadline,
) -> Result<(String, u64, bool), ReadError> {
    sftp::set_timeout(session, deadline)?;
    let initial = match client.lstat(path) {
        Ok(meta) => meta,
        Err(error) if sftp::missing(&error) => return Ok((String::new(), offset, false)),
        Err(error) => return Err(sftp::transport_error(&error)),
    };
    if !initial.is_file()
        || initial.uid != Some(uid)
        || initial.perm.is_none_or(|mode| mode & 0o022 != 0)
    {
        return Err(ReadError::UnsafePath);
    }
    sftp::check_realpath(session, client, path, deadline)?;
    let mut file = client
        .open(path)
        .map_err(|error| sftp::transport_error(&error))?;
    let opened = file.stat().map_err(|error| sftp::transport_error(&error))?;
    if !opened.is_file()
        || opened.uid != initial.uid
        || opened.size != initial.size
        || opened.mtime != initial.mtime
    {
        return Err(ReadError::Changed);
    }
    let size = opened
        .size
        .ok_or(ReadError::Changed)?
        .min(u64::from(u32::MAX));
    let offset = offset.min(size);
    let wanted = (size - offset).min(OUTPUT_CHUNK);
    sftp::set_timeout(session, deadline)?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|_| ReadError::Transport)?;
    let mut bytes = vec![0; wanted as usize];
    file.read_exact(&mut bytes)
        .map_err(|_| ReadError::Changed)?;
    sftp::check_realpath(session, client, path, deadline)?;
    let final_stat = file.stat().map_err(|error| sftp::transport_error(&error))?;
    if final_stat.size != initial.size || final_stat.mtime != initial.mtime {
        return Err(ReadError::Changed);
    }
    Ok((
        String::from_utf8_lossy(&bytes).into_owned(),
        offset + wanted,
        offset + wanted < size,
    ))
}
