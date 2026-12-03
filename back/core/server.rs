//! Container startup and shutdown while the application runs in Python.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

use tokio::process::Command;
use tokio::signal::unix::{Signal, SignalKind, signal};

struct Shutdown {
    terminate: Signal,
    interrupt: Signal,
}

impl Shutdown {
    fn listen() -> io::Result<Self> {
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn requested(&mut self) -> i32 {
        tokio::select! {
            _ = self.terminate.recv() => libc::SIGTERM,
            _ = self.interrupt.recv() => libc::SIGINT,
        }
    }
}

pub fn start(arguments: Vec<OsString>) -> i32 {
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(start_backend(arguments)));
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Backend startup failed: {error}");
            1
        }
    }
}

async fn start_backend(mut arguments: Vec<OsString>) -> Result<i32, String> {
    let Some(program) = arguments.first().cloned() else {
        return Err("a backend command is required".into());
    };
    let is_uvicorn = program == "uvicorn";
    let is_dev = std::env::var_os("APP_ENV").as_deref() == Some(OsStr::new("dev"));
    let mut shutdown =
        Shutdown::listen().map_err(|error| format!("install signal handlers: {error}"))?;

    if is_uvicorn {
        configure_uvicorn(&mut arguments, is_dev)?;
        if is_dev {
            let code = run_stage(
                Command::new("uv").args(["sync", "--frozen"]),
                "uv sync --frozen",
                Duration::from_secs(10),
                true,
                &mut shutdown,
            )
            .await?;
            if code != 0 {
                return Ok(code);
            }
        }
    }

    if is_uvicorn || !is_dev {
        let runtime = std::env::current_exe().map_err(|error| format!("locate DbAdmin runtime: {error}"))?;
        let code = run_stage(
            Command::new(runtime).arg(crate::dbadmin_operator::SUBCOMMAND),
            "galaris-runtime dbadmin-synchronize",
            Duration::from_secs(10),
            true,
            &mut shutdown,
        )
        .await?;
        if code != 0 {
            return Ok(code);
        }
    }

    let mut command = if is_uvicorn && is_dev {
        let mut python = Command::new("python");
        python.args([
            "-Xfrozen_modules=off",
            "-m",
            "debugpy",
            "--listen",
            "0.0.0.0:5678",
            "-m",
        ]);
        python.args(arguments);
        python
    } else {
        let mut command = Command::new(program);
        command.args(&arguments[1..]);
        command
    };
    if is_uvicorn {
        command.env_remove("WEB_CONCURRENCY");
    }
    let label = if is_uvicorn {
        "uvicorn"
    } else {
        "backend command"
    };
    run_stage(
        &mut command,
        label,
        Duration::from_secs(80),
        !is_uvicorn,
        &mut shutdown,
    )
    .await
}

fn configure_uvicorn(arguments: &mut Vec<OsString>, is_dev: bool) -> Result<(), String> {
    for (index, argument) in arguments.iter().enumerate().skip(1) {
        let argument = argument.to_string_lossy();
        let workers = if argument == "--workers" {
            Some(
                arguments
                    .get(index + 1)
                    .and_then(|value| value.to_str())
                    .unwrap_or(""),
            )
        } else {
            argument.strip_prefix("--workers=")
        };
        if workers.is_some_and(|value| value != "1") {
            return Err(
                "Galaris supports one Uvicorn worker per instance. Use --workers 1.".into(),
            );
        }
    }
    arguments.extend(["--workers", "1"].map(OsString::from));
    if !is_dev
        && !arguments
            .iter()
            .any(|argument| argument == "--proxy-headers")
    {
        arguments.extend(["--proxy-headers", "--forwarded-allow-ips", "*"].map(OsString::from));
    }
    if is_dev {
        if !arguments.iter().any(|argument| argument == "--reload") {
            arguments.push("--reload".into());
        }
        let root =
            std::env::current_dir().map_err(|error| format!("locate application: {error}"))?;
        collect_test_exclusions(&root, arguments)
            .map_err(|error| format!("configure development reload exclusions: {error}"))?;
        for pattern in ["tests/*.py", "test_*.py", "*_test.py", "conftest.py"] {
            arguments.extend(["--reload-exclude".into(), OsString::from(pattern)]);
        }
    }
    Ok(())
}

fn collect_test_exclusions(directory: &Path, arguments: &mut Vec<OsString>) -> io::Result<()> {
    for entry in directory.read_dir()? {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") || !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if name == "tests" {
            arguments.extend(["--reload-exclude".into(), path.clone().into_os_string()]);
        }
        collect_test_exclusions(&path, arguments)?;
    }
    Ok(())
}

async fn run_stage(
    command: &mut Command,
    label: &str,
    grace: Duration,
    stop_group: bool,
    shutdown: &mut Shutdown,
) -> Result<i32, String> {
    let mut child = command
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            format!(
                "{label} could not start at {}:{}: {error}",
                file!(),
                line!()
            )
        })?;
    let pid = i32::try_from(child.id().expect("a newly spawned child has a PID"))
        .expect("Linux process IDs fit in i32");

    let (result, interrupted) = tokio::select! {
        biased;
        requested = shutdown.requested() => {
            // Uvicorn owns graceful shutdown of its hot-reload child. Other
            // stages also signal their descendants, including Atlas.
            let recipient = if stop_group { -pid } else { pid };
            signal_process(recipient, requested, label);
            let status = match tokio::time::timeout(grace, child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    eprintln!("Backend stage {label} exceeded its shutdown deadline");
                    signal_process(-pid, libc::SIGKILL, label);
                    child.wait().await
                }
            };
            (status, Some(requested))
        }
        status = child.wait() => (status, None),
    };
    // A shell, Uvicorn reloader or DbAdmin child can exit before a descendant.
    signal_process(-pid, libc::SIGKILL, label);
    let status = result.map_err(|error| format!("{label} could not be reaped: {error}"))?;
    let code = if status.success() {
        interrupted.map_or(0, |signal| 128 + signal)
    } else {
        let code = exit_code(status);
        eprintln!(
            "Backend stage {label} failed ({status}, exit status {code}) at {}:{}",
            file!(),
            line!()
        );
        code
    };
    Ok(code)
}

fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1))
}

fn signal_process(target: i32, signal: i32, label: &str) {
    // SAFETY: target is the PID (or process group) created by run_stage.
    if unsafe { libc::kill(target, signal) } == -1 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            eprintln!("Backend stage {label} could not be signalled: {error}");
        }
    }
}
