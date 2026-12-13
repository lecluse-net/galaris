use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, Write},
    os::fd::FromRawFd,
    process::{Child, Command, ExitStatus, Stdio},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use url::Url;
use uuid::Uuid;

use super::normalized_email;
use crate::core::{
    http::{ApiError, AppState},
    params::reveal_managed_secret,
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
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT name,value FROM params WHERE name=ANY($1)")
                .bind(NAMES)
                .fetch_all(&state.pool)
                .await?;
        let settings: BTreeMap<_, _> = rows.into_iter().collect();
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
        let subject = subject.to_owned();
        match tokio::task::spawn_blocking(move || self.submit(&recipient, &subject, &body)).await {
            Ok(Ok(())) => true,
            Ok(Err(cause)) => {
                tracing::warn!(%cause, "Platform SMTP submission failed");
                false
            }
            Err(_) => {
                tracing::warn!("Platform SMTP submission worker failed");
                false
            }
        }
    }

    fn submit(&self, recipient: &str, subject: &str, body: &str) -> Result<(), String> {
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
                message.as_bytes(),
            )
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
                .map_err(|error| error.kind().to_string())?;
            let Submission::Process(status) = submission else {
                return Err("The SMTP relay did not authenticate the backend".into());
            };
            if status.success() {
                return Ok(());
            }
            // curl code 67 is a rejected login, before any message submission.
            // Never resend if the server could have already accepted DATA.
            if status.code() != Some(67) || index + 1 == mechanisms.len() {
                return Err(format!("curl exited with {status}"));
            }
        }
        unreachable!("at least one authentication mode is selected")
    }

    fn send_once(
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
            "--max-time",
            "8",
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
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::from(config))
            .stderr(Stdio::piped())
            .spawn()?;
        let result = submit_message(&mut child, message, mechanism.is_some());
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

fn submit_message(
    child: &mut Child,
    message: &[u8],
    require_auth: bool,
) -> std::io::Result<Submission> {
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("Missing curl input"))?;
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
            if trace
                .by_ref()
                .take(128 * 1024)
                .read_until(b'\n', &mut line)?
                == 0
            {
                let status = child.wait()?;
                return Ok(if status.success() {
                    Submission::NoAuthentication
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
                let _ = child.kill();
                child.wait()?;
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
    let sent = input.write_all(message);
    drop(input);
    std::io::copy(&mut trace, &mut std::io::sink())?;
    let status = child.wait()?;
    if status.success() {
        sent?;
    }
    Ok(Submission::Process(status))
}
