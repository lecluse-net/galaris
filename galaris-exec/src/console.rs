//! Durable Console receipts. A persisted running operation is never dispatched again.

use crate::editor_runtime::{private_dir, release, use_installation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const CHUNK: usize = 32 * 1024;
const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Request {
    command: String,
    cwd: PathBuf,
    work: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum State {
    Prepared,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum FailureCode {
    CwdNotFound,
}

#[derive(Deserialize, Serialize)]
struct Record {
    request: Request,
    state: State,
    started_ms: u64,
    finished_ms: Option<u64>,
    exit_code: Option<i32>,
    supervisor_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_code: Option<FailureCode>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    options
}

fn lock(directory: &Path, name: &str, nonblocking: bool) -> io::Result<File> {
    let path = directory.join(name);
    let file = private_file().create(true).write(true).open(path)?;
    let flags = libc::LOCK_EX | if nonblocking { libc::LOCK_NB } else { 0 };
    if unsafe { libc::flock(file.as_raw_fd(), flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

fn record(directory: &Path) -> io::Result<Record> {
    Ok(serde_json::from_reader(File::open(
        directory.join("record.json"),
    )?)?)
}

fn write_record(directory: &Path, record: &Record) -> io::Result<()> {
    // All writers hold the intent lock. A retry can replace a partial temporary file.
    let temporary = directory.join(".record.new");
    let mut output = private_file()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temporary)?;
    serde_json::to_writer(&mut output, record)?;
    output.sync_all()?;
    fs::rename(temporary, directory.join("record.json"))?;
    File::open(directory)?.sync_all()?;
    File::open(
        directory
            .parent()
            .ok_or_else(|| io::Error::other("Invalid operation directory"))?,
    )?
    .sync_all()
}

fn checkout(home: &Path, path: &Path) -> io::Result<PathBuf> {
    let cwd = path.canonicalize()?;
    if !cwd.is_dir() || !cwd.starts_with(home) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The operation directory is outside the SSH home",
        ));
    }
    Ok(cwd)
}

fn finish(
    directory: &Path,
    mut receipt: Record,
    state: State,
    exit_code: Option<i32>,
) -> io::Result<()> {
    let _intent = lock(directory, "intent.lock", false)?;
    receipt.state = state;
    receipt.finished_ms = Some(now_ms());
    receipt.exit_code = exit_code;
    write_record(directory, &receipt)
}

fn exited_status(status: ExitStatus) -> (State, Option<i32>) {
    use std::os::unix::process::ExitStatusExt;
    let state = if status.success() {
        State::Completed
    } else {
        State::Failed
    };
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| -signal));
    (state, code)
}

fn terminate(child: &mut Child) -> io::Result<ExitStatus> {
    let group = -(child.id() as i32);
    if unsafe { libc::kill(group, libc::SIGTERM) } == -1
        && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    {
        return Err(io::Error::last_os_error());
    }
    let deadline = Instant::now() + STOP_GRACE;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // A Child PID is not reusable until it has been reaped.
    if unsafe { libc::kill(group, libc::SIGKILL) } == -1
        && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    {
        return Err(io::Error::last_os_error());
    }
    child.wait()
}

fn supervise(home: &Path, directory: &Path) -> io::Result<()> {
    let _running = match lock(directory, "execution.lock", true) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut receipt;
    {
        let _intent = lock(directory, "intent.lock", false)?;
        receipt = record(directory)?;
        if receipt.state != State::Prepared {
            return Ok(());
        }
        receipt.state = State::Running;
        receipt.supervisor_pid = Some(std::process::id());
        // The claim must survive a crash before any external effect takes place.
        write_record(directory, &receipt)?;
    }

    let stdin_path = directory.join("stdin");
    let fifo = std::ffi::CString::new(stdin_path.as_os_str().as_bytes())?;
    if unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let input = private_file().read(true).write(true).open(stdin_path)?;
    let stdout_path = directory.join("stdout");
    let stderr_path = directory.join("stderr");
    let stdout = private_file()
        .create_new(true)
        .write(true)
        .open(&stdout_path)?;
    let stderr = private_file()
        .create_new(true)
        .write(true)
        .open(&stderr_path)?;
    let cwd = match checkout(home, &receipt.request.cwd) {
        Ok(cwd) => cwd,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            receipt.failure_code = Some(FailureCode::CwdNotFound);
            return finish(directory, receipt, State::Failed, None);
        }
        Err(error) => return Err(error),
    };
    if cwd != receipt.request.cwd {
        return Err(io::Error::other(
            "The operation directory changed before execution",
        ));
    }
    let cancelled = directory.join("cancel");
    if cancelled.exists() {
        return finish(directory, receipt, State::Cancelled, None);
    }
    let supervisor = unsafe { libc::getpid() };
    let mut process = Command::new("/bin/bash");
    process
        .arg("-c")
        .arg(&receipt.request.command)
        .current_dir(cwd)
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    // The supervisor is single-threaded. This hook uses only process syscalls.
    unsafe {
        process.pre_exec(move || {
            if libc::setsid() == -1
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != supervisor {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let (state, code) = match process.spawn() {
        Ok(mut child) => loop {
            if let Some(status) = child.try_wait()? {
                break exited_status(status);
            }
            if cancelled.exists() {
                break (State::Cancelled, exited_status(terminate(&mut child)?).1);
            }
            std::thread::sleep(Duration::from_millis(25));
        },
        Err(error) => {
            writeln!(
                OpenOptions::new().append(true).open(&stderr_path)?,
                "Starting Console command: {error}"
            )?;
            (State::Failed, Some(1))
        }
    };
    File::open(&stdout_path)?.sync_all()?;
    File::open(&stderr_path)?.sync_all()?;
    finish(directory, receipt, state, code)
}

fn launch(home: &Path, directory: &Path) -> io::Result<()> {
    let null = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    // Authorization is single-threaded and no operation locks are held here.
    let pid = unsafe { libc::fork() };
    if pid != 0 {
        return if pid == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
    }
    for fd in [0, 1, 2] {
        if unsafe { libc::dup2(null.as_raw_fd(), fd) } == -1 {
            unsafe { libc::_exit(1) };
        }
    }
    drop(null);
    if unsafe { libc::setsid() } == -1 {
        unsafe { libc::_exit(1) };
    }
    let result = supervise(home, directory);
    if let Err(error) = &result {
        // Separately retain supervisor failures. Do not turn an ambiguous claim into a replay.
        if let Ok(mut log) = private_file()
            .create(true)
            .append(true)
            .open(directory.join("supervisor.log"))
        {
            let _ = writeln!(log, "{error}");
        }
    }
    unsafe { libc::_exit(i32::from(result.is_err())) }
}

fn read_output(path: &Path, offset: u64) -> io::Result<(String, u64, bool)> {
    let mut input = match File::open(path) {
        Ok(input) => input,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((String::new(), offset, false));
        }
        Err(error) => return Err(error),
    };
    let size = input.metadata()?.len().min(u32::MAX as u64);
    let offset = offset.min(size);
    input.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    input
        .take((CHUNK as u64).min(size - offset))
        .read_to_end(&mut bytes)?;
    let end = offset + bytes.len() as u64;
    Ok((
        String::from_utf8_lossy(&bytes).into_owned(),
        end,
        end < size,
    ))
}

fn live(directory: &Path) -> io::Result<bool> {
    match lock(directory, "execution.lock", true) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(true),
        Err(error) => Err(error),
    }
}

fn legacy_running(metadata: &Value) -> bool {
    if metadata["state"] == "prepared" {
        return true;
    }
    if metadata["state"] != "running" {
        return false;
    }
    let Some(pid) = metadata["pid"].as_u64() else {
        return false;
    };
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, fields)) = stat.rsplit_once(')') else {
        return false;
    };
    let mut fields = fields.split_whitespace();
    if fields.next() == Some("Z") {
        return false;
    }
    let Some(ticks) = fields.nth(18) else {
        return false;
    };
    let Ok(boot) = fs::read_to_string("/proc/sys/kernel/random/boot_id") else {
        return false;
    };
    let identity = format!("{}:{ticks}", boot.trim());
    metadata["process_identity"].as_str() == Some(identity.as_str())
}

pub fn require_legacy_idle(home: &Path) -> io::Result<()> {
    let sessions = match fs::read_dir(home.join(".galaris/sessions")) {
        Ok(sessions) => sessions,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for session in sessions {
        let session = session?;
        if Uuid::parse_str(&session.file_name().to_string_lossy()).is_err()
            || !session.file_type()?.is_dir()
        {
            continue;
        }
        let record = session.path().join("metadata.json");
        let metadata: Value = match File::open(record) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if legacy_running(&metadata) {
            return Err(io::Error::other(
                "A legacy Console operation is still running or awaiting recovery",
            ));
        }
    }
    Ok(())
}

fn legacy_receipt(
    home: &Path,
    run_id: Uuid,
    cursor: u64,
    expected: Option<&Request>,
) -> io::Result<Option<Value>> {
    let directory = home.join(".galaris/sessions").join(run_id.to_string());
    if !directory.exists() || directory.canonicalize()? != directory {
        return Ok(None);
    }
    let metadata: Value = match File::open(directory.join("metadata.json")) {
        Ok(file) => serde_json::from_reader(file)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if let Some(request) = expected {
        let cwd = request.cwd.to_string_lossy();
        if metadata["command"] != request.command
            || metadata["cwd"] != cwd.as_ref()
            || metadata["work_id"].as_str() != request.work.as_deref()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The operation id already belongs to a different legacy command",
            ));
        }
    }
    let status = match metadata["state"].as_str() {
        Some(state @ ("completed" | "failed" | "cancelled")) => state,
        _ if legacy_running(&metadata) => "running",
        _ => "outcome_unknown",
    };
    let (out, out_end, out_more) = read_output(&directory.join("stdout"), cursor >> 32)?;
    let (err, err_end, err_more) =
        read_output(&directory.join("stderr"), cursor & u32::MAX as u64)?;
    let when = metadata["finished_at"]
        .as_f64()
        .unwrap_or(now_ms() as f64 / 1000.0);
    let duration = (when - metadata["started_at"].as_f64().unwrap_or(when)).max(0.0);
    Ok(Some(json!({
        "run_id": run_id.to_string(), "status": status, "exit_code": metadata["exit_code"],
        "stdout": out, "stderr": err, "stdout_truncated": out_more, "stderr_truncated": err_more,
        "duration_ms": (duration * 1000.0) as u64, "cwd": metadata["cwd_relative"].as_str().unwrap_or("."),
        "cursor": (out_end << 32) | err_end, "files": [],
    })))
}

fn report(home: &Path, directory: &Path, run_id: Uuid, cursor: u64) -> io::Result<Value> {
    let mut receipt = record(directory)?;
    let supervisor_alive = receipt.state == State::Running && live(directory)?;
    if receipt.state == State::Running && !supervisor_alive {
        // The record may have become terminal between opening it and taking the lock.
        receipt = record(directory)?;
    }
    let status = match receipt.state {
        State::Prepared => "running",
        State::Running if supervisor_alive => "running",
        State::Running => "outcome_unknown",
        State::Completed => "completed",
        State::Failed => "failed",
        State::Cancelled => "cancelled",
    };
    let (out, out_end, out_more) = read_output(&directory.join("stdout"), cursor >> 32)?;
    let (err, err_end, err_more) =
        read_output(&directory.join("stderr"), cursor & u32::MAX as u64)?;
    let cwd = receipt
        .request
        .cwd
        .strip_prefix(home)
        .map_err(|_| io::Error::other("Invalid operation receipt directory"))?;
    let mut result = json!({
        "run_id": run_id.to_string(), "status": status, "exit_code": receipt.exit_code,
        "stdout": out, "stderr": err, "stdout_truncated": out_more, "stderr_truncated": err_more,
        "duration_ms": receipt.finished_ms.unwrap_or_else(now_ms).saturating_sub(receipt.started_ms),
        "cwd": if cwd.as_os_str().is_empty() { Path::new(".") } else { cwd },
        "cursor": (out_end << 32) | err_end, "files": [],
    });
    if let Some(code) = receipt.failure_code {
        result["failure_code"] = json!(code);
    }
    Ok(result)
}

pub fn execute(
    installation: &str,
    connection: &str,
    action: &str,
    run_id: Uuid,
    data: &[u8],
) -> io::Result<Value> {
    let (home, connection, _) = release(installation, connection)?;
    // The supervisor inherits this lock, so an active operation prevents removal.
    let _installation = use_installation(&connection)?;
    crate::installations::require_active(&connection, installation)?;
    let operations = connection.join("operations");
    private_dir(&operations)?;
    let directory = operations.join(run_id.to_string());
    let mut cursor = 0;
    if action == "start" {
        let mut request: Request = serde_json::from_slice(data)?;
        request.command = request.command.trim().to_owned();
        if request.command.is_empty() || request.command.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid Console command",
            ));
        }
        if directory.exists() {
            crate::editor_runtime::validate_private_dir(&directory)?;
            // An acknowledged rejection is immutable even if the path now resolves elsewhere.
            if let Ok(previous) = record(&directory)
                && previous.request == request
                && previous.failure_code.is_some()
            {
                return report(&home, &directory, run_id, 0);
            }
        }
        let missing_cwd = match checkout(&home, &request.cwd) {
            Ok(cwd) => {
                request.cwd = cwd;
                false
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && request.cwd.strip_prefix(&home).is_ok_and(|relative| {
                        relative
                            .components()
                            .all(|part| matches!(part, Component::Normal(_)))
                    }) =>
            {
                true
            }
            Err(error) => return Err(error),
        };
        if !directory.exists()
            && let Some(receipt) = legacy_receipt(&home, run_id, 0, Some(&request))?
        {
            return Ok(receipt);
        }
        private_dir(&directory)?;
        {
            let _intent = lock(&directory, "intent.lock", false)?;
            match record(&directory) {
                Ok(previous) if previous.request == request => (),
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "The operation id already belongs to a different command, directory or work",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let now = now_ms();
                    // Store the rejection under the same intent lock as a launch.
                    write_record(
                        &directory,
                        &Record {
                            request,
                            state: if missing_cwd {
                                State::Failed
                            } else {
                                State::Prepared
                            },
                            started_ms: now,
                            finished_ms: missing_cwd.then_some(now),
                            exit_code: None,
                            supervisor_pid: None,
                            failure_code: missing_cwd.then_some(FailureCode::CwdNotFound),
                        },
                    )?;
                }
                Err(error) => return Err(error),
            }
        }
        if record(&directory)?.state == State::Prepared {
            launch(&home, &directory)?;
        }
    } else {
        match fs::symlink_metadata(&directory) {
            Ok(_) => crate::editor_runtime::validate_private_dir(&directory)?,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && matches!(action, "poll" | "stop") =>
            {
                let offset = if action == "poll" {
                    serde_json::from_slice(data)?
                } else {
                    0
                };
                return Ok(legacy_receipt(&home, run_id, offset, None)?.unwrap_or_else(|| json!({
                    "run_id": run_id.to_string(), "status": "outcome_unknown", "exit_code": null,
                })));
            }
            Err(error) => return Err(error),
        }
        match action {
            "poll" => {
                cursor = serde_json::from_slice(data)?;
                if record(&directory)?.state == State::Prepared {
                    launch(&home, &directory)?;
                }
            }
            "write" => {
                if data.len() > CHUNK
                    || record(&directory)?.state != State::Running
                    || !live(&directory)?
                {
                    return Err(io::Error::other(
                        "The Console operation is not accepting this input",
                    ));
                }
                let path = directory.join("stdin");
                OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(path)?
                    .write_all(data)?;
            }
            "stop" if data.is_empty() => {
                {
                    let _intent = lock(&directory, "intent.lock", false)?;
                    let mut receipt = record(&directory)?;
                    if receipt.state == State::Prepared {
                        receipt.state = State::Cancelled;
                        receipt.finished_ms = Some(now_ms());
                        write_record(&directory, &receipt)?;
                    } else if receipt.state == State::Running && live(&directory)? {
                        let path = directory.join("cancel");
                        private_file()
                            .create(true)
                            .write(true)
                            .open(path)?
                            .sync_all()?;
                        File::open(&directory)?.sync_all()?;
                    }
                }
                let deadline = Instant::now() + STOP_GRACE + Duration::from_millis(300);
                while record(&directory)?.state == State::Running
                    && live(&directory)?
                    && Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Unknown Console operation",
                ));
            }
        }
    }
    report(&home, &directory, run_id, cursor)
}
