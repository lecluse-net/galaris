//! Start the official Claude CLI and drive its Task control channel.

use std::env;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

mod claude_task_transport;

fn main() -> ExitCode {
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--galaris-turn-v1")) {
        return claude_task_transport::run();
    }
    let (stage, error) = launch();
    // Error messages may contain paths or payloads. Emit only the stage and
    // numeric OS error, which the existing transport records without raw stderr.
    eprintln!(
        "Claude launcher failed ({stage}, errno={})",
        error.raw_os_error().unwrap_or(0)
    );
    ExitCode::FAILURE
}

fn launch() -> (&'static str, io::Error) {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => return ("configuration", error),
    };
    if let Err(error) = bind_parent(config.worker) {
        return ("worker", error);
    }
    let slot = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&config.slot)
    {
        Ok(file) => file,
        Err(error) => return ("open-slot", error),
    };
    let fd = slot.as_raw_fd();
    // SAFETY: fd belongs to slot and is open until launch returns or exec
    // replaces the process. The CLI must inherit the lock across exec.
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == -1 {
        return ("lock-slot", io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
        return ("inherit-slot", io::Error::last_os_error());
    }
    let error = Command::new(config.binary)
        .args(env::args_os().skip(1))
        .current_dir(&config.workspace)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("HOME", &config.workspace)
        .env("CLAUDE_CONFIG_DIR", &config.workspace)
        .env("TMPDIR", &config.workspace)
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-py")
        .env("CLAUDE_AGENT_SDK_VERSION", config.sdk_version)
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("ENABLE_TOOL_SEARCH", "false")
        .env("ANTHROPIC_BASE_URL", config.gateway)
        .env("ANTHROPIC_API_KEY", config.credential)
        .exec();
    ("exec", error)
}

fn bind_parent(worker: libc::pid_t) -> io::Result<()> {
    // SAFETY: prctl takes scalar arguments for this option, and getppid has no
    // preconditions. Checking after prctl closes the parent-death startup race.
    if unsafe {
        libc::prctl(
            libc::PR_SET_PDEATHSIG,
            libc::SIGKILL as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        )
    } == -1
    {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::getppid() } != worker {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    Ok(())
}

struct Config {
    binary: OsString,
    workspace: OsString,
    slot: OsString,
    worker: libc::pid_t,
    sdk_version: OsString,
    gateway: OsString,
    credential: OsString,
}

impl Config {
    fn from_env() -> io::Result<Self> {
        fn required(name: &str) -> io::Result<OsString> {
            env::var_os(name)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))
        }

        let worker = required("GALARIS_CLAUDE_WORKER_PID")?
            .to_str()
            .and_then(|value| value.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        Ok(Self {
            binary: required("GALARIS_CLAUDE_BINARY")?,
            workspace: required("GALARIS_CLAUDE_WORKSPACE")?,
            slot: required("GALARIS_CLAUDE_SLOT")?,
            worker,
            sdk_version: required("CLAUDE_AGENT_SDK_VERSION")?,
            gateway: required("GALARIS_CLAUDE_GATEWAY")?,
            credential: required("GALARIS_CLAUDE_CREDENTIAL")?,
        })
    }
}
