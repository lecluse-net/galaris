//! Execution of the packaged Atlas comparison and application commands.

use std::io::{self, BufRead, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::time::Duration;

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::signal::unix::{Signal, SignalKind, signal};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Plan,
    StructuredPlan,
    Apply,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) source_url: String,
    pub(crate) target_url: String,
    pub(crate) expansion_config: Option<String>,
    pub(crate) phase: Phase,
    pub(crate) timeout_ms: u64,
}

#[derive(Serialize)]
pub(crate) struct Capture {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) failure: Option<String>,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid DbAdmin Atlas request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start DbAdmin Atlas runtime: {error}"))?;
    let capture = runtime.block_on(async {
        let mut shutdown = signal(SignalKind::terminate())
            .map_err(|error| format!("Atlas could not watch for cancellation at {}:{}: {error}", file!(), line!()))?;
        execute(&request, &mut shutdown).await
    })?;
    send(output, json!(capture)).map_err(str::to_owned)
}

pub(crate) async fn execute(request: &Request, shutdown: &mut Signal) -> Result<Capture, String> {
    let (stage, flag) = match request.phase {
        Phase::Plan => ("plan", "--dry-run"),
        Phase::StructuredPlan => ("structured plan", "--dry-run"),
        Phase::Apply => ("apply", "--auto-approve"),
    };
    let mut command = Command::new("/bin/atlas");
    command.args([
        "schema",
        "apply",
        "--url",
        &request.source_url,
        "--to",
        &request.target_url,
        "--lock-timeout",
        "60s",
    ]);
    if let Some(config) = &request.expansion_config {
        command.args(["--config", config, "--env", "expand"]);
    }
    if matches!(request.phase, Phase::StructuredPlan) {
        command.args(["--format", "{{ json . }}"]);
    }
    command
        .arg(flag)
        // Atlas must not inherit credentials or deployment defaults owned by native effects.
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for name in ["PGSSLMODE", "PGSSLROOTCERT", "PGSSLCERT", "PGSSLKEY"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }

    let parent = std::process::id();
    // SAFETY: the post-fork callback only uses Linux process syscalls and
    // constructs OS errors. The PID check covers death before prctl ran.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) == -1
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::EINTR));
            }
            Ok(())
        });
    }

    let mut child = command.spawn().map_err(|error| {
        format!(
            "Atlas {stage} could not start at {}:{}: {error}",
            file!(),
            line!()
        )
    })?;
    let mut stdout = child.stdout.take().expect("Atlas stdout was piped");
    let mut stderr = child.stderr.take().expect("Atlas stderr was piped");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let outcome = tokio::select! {
        result = tokio::time::timeout(Duration::from_millis(request.timeout_ms), async {
            tokio::try_join!(
                child.wait(),
                stdout.read_to_end(&mut out),
                stderr.read_to_end(&mut err)
            )
        }) => match result {
            Ok(Ok((status, _, _))) => Ok(status),
            Ok(Err(error)) => Err(format!("could not collect output: {error}")),
            Err(_) => Err("timed out".to_owned()),
        },
        _ = shutdown.recv() => Err("was interrupted".to_owned()),
    };
    let failure = match outcome {
        Ok(status) if status.success() => None,
        Ok(status) => {
            let code = status
                .code()
                .unwrap_or_else(|| -status.signal().unwrap_or_default());
            Some(format!(
                "Atlas {stage} failed with exit code {code} at {}:{}",
                file!(),
                line!()
            ))
        }
        Err(reason) => {
            let mut message = format!("Atlas {stage} {reason} at {}:{}", file!(), line!());
            if let Err(error) = child.kill().await {
                message.push_str(&format!(
                    "\nAtlas {stage} could not terminate and reap its child: {error}"
                ));
            }
            Some(message)
        }
    };
    Ok(Capture {
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        failure,
    })
}
