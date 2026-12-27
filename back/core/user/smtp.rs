use std::{
    fs::File,
    io::{Seek, Write},
    os::fd::FromRawFd,
    process::{ExitStatus, Stdio},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
};
use url::Url;
use uuid::Uuid;

use super::normalized_email;
use crate::core::{
    http::{ApiError, AppState},
    params::{reveal_managed_secret, stored_values_in},
};

mod kerberos;

pub(super) struct Transport {
    endpoint: Url,
    sender: String,
    security: Security,
    authentication: Authentication,
}

#[derive(Clone, Copy)]
enum Security {
    None,
    StartTls,
    Tls,
}

#[derive(Clone, Copy)]
enum Authentication {
    None,
    Automatic,
    Password,
    CramMd5,
    Gssapi,
    Ntlm,
}

enum Submission {
    Process(ExitStatus),
    LoginRejected(ExitStatus),
    NoAuthentication,
}

const NAMES: &[&str] = &[
    "PLATFORM_SMTP_HOST",
    "PLATFORM_SMTP_PORT",
    "PLATFORM_SMTP_SECURITY",
    "PLATFORM_SMTP_FROM",
    "PLATFORM_SMTP_AUTHENTICATION",
    "PLATFORM_SMTP_USERNAME",
    "PLATFORM_SMTP_PASSWORD",
];

impl Transport {
    pub(super) async fn load(state: &AppState) -> Result<Option<Self>, ApiError> {
        let settings = stored_values_in(&state.pool, NAMES).await?;
        let get = |name| {
            settings
                .get(name)
                .and_then(Option::as_deref)
                .unwrap_or_default()
        };
        let host = get("PLATFORM_SMTP_HOST").trim();
        let Some(sender) = normalized_email(get("PLATFORM_SMTP_FROM")) else {
            return Ok(None);
        };
        if host.is_empty() {
            return Ok(None);
        }
        let Ok(port) = get("PLATFORM_SMTP_PORT").parse::<u16>() else {
            return Ok(None);
        };
        if port == 0 {
            return Ok(None);
        }
        let security = match get("PLATFORM_SMTP_SECURITY") {
            "none" => Security::None,
            "starttls" => Security::StartTls,
            "tls" => Security::Tls,
            _ => return Ok(None),
        };
        let username = get("PLATFORM_SMTP_USERNAME").trim();
        let configured_password = get("PLATFORM_SMTP_PASSWORD");
        let authentication = match get("PLATFORM_SMTP_AUTHENTICATION") {
            "none" => Authentication::None,
            "auto" if username.is_empty() && configured_password.is_empty() => Authentication::None,
            "auto" if !username.is_empty() && !configured_password.is_empty() => {
                Authentication::Automatic
            }
            "password" if !username.is_empty() && !configured_password.is_empty() => {
                Authentication::Password
            }
            "cram-md5" if !username.is_empty() && !configured_password.is_empty() => {
                Authentication::CramMd5
            }
            "ntlm" if !username.is_empty() && !configured_password.is_empty() => {
                Authentication::Ntlm
            }
            "gssapi" => Authentication::Gssapi,
            _ => return Ok(None),
        };
        let scheme = if matches!(security, Security::Tls) {
            "smtps"
        } else {
            "smtp"
        };
        let mut endpoint =
            Url::parse(&format!("{scheme}://localhost/")).map_err(|_| ApiError::internal())?;
        if endpoint.set_host(Some(host)).is_err() || endpoint.set_port(Some(port)).is_err() {
            return Ok(None);
        }
        // GSSAPI uses the backend's Kerberos ticket, not the credentials used
        // for password or NTLM authentication.
        if !matches!(
            authentication,
            Authentication::None | Authentication::Gssapi
        ) {
            let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
            let password = reveal_managed_secret(encryption, configured_password)
                .map_err(|_| ApiError::internal())?;
            if endpoint.set_username(username).is_err()
                || endpoint.set_password(Some(&password)).is_err()
            {
                return Ok(None);
            }
        }
        Ok(Some(Self {
            endpoint,
            sender,
            security,
            authentication,
        }))
    }

    pub(super) async fn send(self, recipient: String, subject: &str, body: String) -> bool {
        let Some(recipient) = normalized_email(&recipient) else {
            return false;
        };
        match self.submit(&recipient, subject, &body).await {
            Ok(()) => true,
            Err(cause) => {
                tracing::warn!(%cause, "Platform SMTP submission failed");
                false
            }
        }
    }

    async fn submit(&self, recipient: &str, subject: &str, body: &str) -> Result<(), String> {
        let domain = self
            .sender
            .rsplit_once('@')
            .map(|(_, domain)| domain)
            .ok_or("Invalid sender")?;
        let content = STANDARD.encode(body);
        let encoded_body: String = content
            .as_bytes()
            .chunks(76)
            .map(|line| format!("{}\r\n", String::from_utf8_lossy(line)))
            .collect();
        let date = Utc::now().to_rfc2822();
        let subject = STANDARD.encode(subject);
        let id = Uuid::new_v4();
        let message = format!(
            "From: {}\r\nTo: {recipient}\r\nDate: {date}\r\nMessage-ID: <{id}@{domain}>\r\nSubject: =?UTF-8?B?{subject}?=\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{encoded_body}",
            self.sender
        );
        if matches!(self.authentication, Authentication::Gssapi) {
            return kerberos::submit(
                &self.endpoint,
                self.security,
                &self.sender,
                recipient,
                message,
            )
            .await
            .map_err(str::to_owned);
        }
        let mechanisms: &[Option<&str>] = match self.authentication {
            Authentication::None => &[None],
            Authentication::Automatic => &[Some("CRAM-MD5"), Some("PLAIN"), Some("LOGIN")],
            Authentication::Password => &[Some("PLAIN"), Some("LOGIN")],
            Authentication::CramMd5 => &[Some("CRAM-MD5")],
            Authentication::Gssapi => unreachable!("Kerberos authenticates the relay mutually"),
            Authentication::Ntlm => &[Some("NTLM")],
        };
        for (index, mechanism) in mechanisms.iter().enumerate() {
            let submission = self
                .send_once(recipient, message.as_bytes(), *mechanism)
                .await
                .map_err(|error| error.kind().to_string())?;
            match submission {
                Submission::Process(status) if status.success() => return Ok(()),
                // Only try another mechanism if the login was rejected
                // while the entire message was still withheld.
                Submission::LoginRejected(_) if index + 1 < mechanisms.len() => continue,
                Submission::LoginRejected(status) | Submission::Process(status) => {
                    return Err(format!("curl exited with {status}"));
                }
                Submission::NoAuthentication => {
                    return Err("The SMTP relay did not authenticate the backend".into());
                }
            }
        }
        unreachable!("at least one authentication mode is selected")
    }

    async fn send_once(
        &self,
        recipient: &str,
        message: &[u8],
        mechanism: Option<&str>,
    ) -> std::io::Result<Submission> {
        // curl is already shipped with the Rust runtime. Pass the credentials
        // in an anonymous memory file instead of argv, the environment or disk.
        let fd = unsafe { libc::memfd_create(c"galaris-smtp-config".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: memfd_create returned a new descriptor owned by this process.
        let mut config = unsafe { File::from_raw_fd(fd) };
        writeln!(config, "url = \"{}\"", self.endpoint)?;
        if let Some(mechanism) = mechanism {
            writeln!(config, "login-options = \"AUTH={mechanism}\"")?;
        }
        config.rewind()?;
        let mut command = Command::new("curl");
        command.args([
            "--disable",
            "--silent",
            "--show-error",
            "--noproxy",
            "*",
            "--proto",
            "=smtp,smtps",
            "--config",
            "/proc/self/fd/1",
            "--mail-from",
            &self.sender,
            "--mail-rcpt",
            recipient,
            "--upload-file",
            "-",
            "--output",
            "/dev/null",
        ]);
        if matches!(self.security, Security::StartTls) {
            command.arg("--ssl-reqd");
        }
        if mechanism.is_some() {
            command.arg("--verbose");
        }
        let mut child = launch(command.stdout(Stdio::from(config)))?;
        let result = submit_message(&mut child, message, mechanism.is_some()).await;
        if result.is_err() {
            let _ = child.kill().await;
        }
        result
    }
}

fn launch(command: &mut Command) -> std::io::Result<Child> {
    command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

async fn submit_message(
    child: &mut Child,
    message: &[u8],
    require_auth: bool,
) -> std::io::Result<Submission> {
    let mut trace = BufReader::new(
        child
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("Missing curl trace"))?,
    );
    if require_auth {
        // libcurl can proceed with MAIL if the relay advertises no SASL. Keep
        // stdin open but withhold all DATA until it confirms an AUTH exchange.
        // The trace is parsed in memory and never logged or returned.
        let mut started = false;
        let mut line = Vec::new();
        loop {
            line.clear();
            if trace.read_until(b'\n', &mut line).await? == 0 {
                let status = child.wait().await?;
                return Ok(if status.success() {
                    Submission::NoAuthentication
                } else if status.code() == Some(67) {
                    Submission::LoginRejected(status)
                } else {
                    Submission::Process(status)
                });
            }
            if !line.ends_with(b"\n")
                || line.starts_with(b"> MAIL FROM:")
                || line.starts_with(b"> DATA\r")
            {
                // Close the connection before giving curl any message bytes or
                // closing its stdin. The relay cannot accept a completed DATA.
                let _ = child.start_kill();
                child.wait().await?;
                return Ok(Submission::NoAuthentication);
            }
            if line.starts_with(b"> AUTH ") {
                started = true;
            }
            if started && (line.starts_with(b"< 235 ") || line.starts_with(b"< 235\r")) {
                break;
            }
        }
    }
    // Drain stderr while writing. Waiting for one pipe to empty before
    // servicing the other can deadlock on a large transfer.
    // Keep stdin owned by the child until a complete write. Cancelling a
    // pending write kills curl before its pipe can signal a successful EOF.
    let send = async {
        let input = child.stdin.as_mut()
            .ok_or_else(|| std::io::Error::other("Missing curl input"))?;
        input.write_all(message).await?;
        drop(child.stdin.take());
        Ok::<(), std::io::Error>(())
    };
    let mut sink = tokio::io::sink();
    tokio::try_join!(send, tokio::io::copy(&mut trace, &mut sink))?;
    Ok(Submission::Process(child.wait().await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, time::{Duration, timeout}};

    #[tokio::test]
    async fn cancellation_terminates_the_process_waiting_for_auth() {
        // This stand-in deliberately ignores stdin, so merely closing the
        // upload pipe cannot terminate it. Its stdout proves process exit.
        let mut command = Command::new("sh");
        command.args(["-c", r"printf '> AUTH PLAIN\r\n' >&2; printf R; exec sleep 60"])
            .stdout(Stdio::piped());
        let mut child = launch(&mut command).unwrap();
        let mut witness = child.stdout.take().unwrap();
        let request = tokio::spawn(async move {
            submit_message(&mut child, b"synthetic body", true).await
        });
        let mut byte = [0];
        timeout(Duration::from_secs(5), witness.read_exact(&mut byte)).await.unwrap().unwrap();
        assert_eq!(byte, [b'R']);
        request.abort();
        assert!(request.await.is_err_and(|e| e.is_cancelled()));
        assert_eq!(timeout(Duration::from_secs(5), witness.read(&mut byte)).await.unwrap().unwrap(), 0);
    }

    #[tokio::test]
    async fn only_a_rejected_login_before_data_allows_another_mechanism() {
        let run = |script: &'static str| async move {
            let mut command = Command::new("sh");
            command.args(["-c", script]).stdout(Stdio::null());
            let mut child = launch(&mut command).unwrap();
            submit_message(&mut child, b"synthetic body", true).await.unwrap()
        };
        assert!(matches!(run("exit 67").await, Submission::LoginRejected(_)));
        assert!(matches!(
            run(r"printf '> MAIL FROM:<test@example.invalid>\r\n' >&2; exec cat").await,
            Submission::NoAuthentication
        ));
        assert!(matches!(
            run(r"printf '> AUTH PLAIN\r\n< 235 OK\r\n' >&2; cat >/dev/null; exit 67").await,
            Submission::Process(code) if code.code() == Some(67)
        ));
    }
}
