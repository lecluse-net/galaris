//! Control a Code session only on its already resolved, pinned Console.
mod endpoint;
pub(crate) use endpoint::{EditorEndpoint, EditorStream};

use std::{
    io::{Read, Write},
    time::Duration,
};

use serde_json::{Value, json};
use ssh2::{Channel, Session};
use uuid::Uuid;

use crate::app::console::{BoundConsole, RepositoryTarget, ssh::{self as sftp, ReadError, Installation}};

const UNAVAILABLE: &str = "code_editor_unavailable";
const START_FAILED: &str = "code_editor_start_failed";
const EXTERNAL: &str = "code_editor_external_unreachable";
const EMBEDDED: &str = "code_editor_embedded_unreachable";
const REJECTED: &str = "code_editor_credentials_rejected";
type Outcome = Result<(), &'static str>;

struct Control {
    action: &'static str,
    id: Uuid,
    data: Value,
}

impl Control {
    fn new(id: Uuid, verb: &str, data: Value) -> Result<Self, &'static str> {
        let action = match verb {
            "open" if data.is_object() => "start",
            "touch" if data.is_null() => "touch",
            "stop" if data.is_boolean() => "stop",
            "navigate" if data.is_object() => "navigate",
            _ => return Err(UNAVAILABLE),
        };
        Ok(Self { action, id, data })
    }

    fn broker(self) -> (&'static str, String, Vec<u8>) {
        let path = format!("/sessions/{}", self.id);
        match self.action {
            "start" => {
                let mut body = self.data;
                body["session"] = json!(self.id);
                ("POST", "/sessions".into(), body.to_string().into_bytes())
            }
            "stop" => {
                let suffix = if self.data == true { "?discard=true" } else { "" };
                ("DELETE", format!("{path}{suffix}"), vec![])
            }
            "navigate" => ("POST", format!("{path}/navigate"), self.data.to_string().into_bytes()),
            _ => ("POST", format!("{path}/touch"), vec![]),
        }
    }

    fn signed_payload(&self) -> Vec<u8> {
        match self.action {
            "start" => {
                let mut data = self.data.clone();
                if let Some(fields) = data.as_object_mut() {
                    fields.remove("home");
                    fields.remove("session");
                }
                data.to_string().into_bytes()
            }
            "touch" => vec![],
            _ => self.data.to_string().into_bytes(),
        }
    }
}

pub(crate) fn navigation(file: Option<&str>, view: Option<&str>) -> Value {
    json!({"file": file, "view": view.unwrap_or("changes")})
}

impl EditorEndpoint {
    pub(crate) async fn open(self, target: &RepositoryTarget, mode: &str) -> Outcome {
        let payload = json!({
            "root": target.checkout.root, "home": target.checkout.home, "mode": mode,
            "git_paths": target.checkout.git_paths, "root_identity": target.root_identity,
            "git_identities": target.git_identities,
        });
        self.control("open", payload).await
    }

    pub(crate) async fn navigate(self, navigation: Value) -> Outcome {
        self.control("navigate", navigation).await
    }

    pub(crate) async fn touch(self) -> Outcome {
        self.control("touch", Value::Null).await
    }

    pub(crate) async fn stop(self) -> Outcome {
        self.control("stop", json!(false)).await
    }

    async fn control(self, verb: &str, payload: Value) -> Outcome {
        let request = Control::new(self.id, verb, payload)?;
        let Some(ssh) = self.ssh else {
            return embedded(request, self.credential.as_deref().ok_or(REJECTED)?).await;
        };
        sftp::with_session(
            ssh,
            move |session, deadline| {
                if let Some(key) = self.key {
                    signed(session, deadline, key, request)
                } else {
                    let port = self.port.ok_or(ReadError::InvalidConfiguration)?;
                    let token = self.credential.ok_or(ReadError::InvalidConfiguration)?;
                    legacy_request(session, deadline, port, &token, request)
                }
            },
        )
        .await
        .map_err(|_| EXTERNAL)?
    }
}

// The Python broker compares ASCII strings, and credentials enter a
// single HTTP field. Spaces inside a credential are preserved.
fn valid_control_token(token: &str) -> bool {
    !token.is_empty()
        && token.is_ascii()
        && reqwest::header::HeaderValue::from_bytes(token.as_bytes()).is_ok()
}

fn broker_result(status: u16, text: &str) -> Outcome {
    match (status, text) {
        (200..=299, _) => Ok(()),
        (410, _) => Err("gone"),
        (403, "Runtime authentication required") => Err(REJECTED),
        (409, "Session target cannot change" | "Retained session target cannot change") => {
            Err("code_editor_profile_conflict")
        }
        (429, "Editor session quota reached") => Err("code_editor_busy"),
        (429, "Retained profile quota reached; administrator cleanup is required") => {
            Err("code_editor_profile_limit")
        }
        (502, "Editor runtime could not start") => Err(START_FAILED),
        (503, "Editor update in progress") => Err("code_editor_updating"),
        _ => Err(UNAVAILABLE),
    }
}

async fn embedded(request: Control, token: &str) -> Outcome {
    let (method, path, body) = request.broker();
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build().map_err(|_| EMBEDDED)?;
    let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| UNAVAILABLE)?;
    let mut response = client.request(method, format!("http://{}{path}", endpoint::BROKER))
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(body)
        .send().await.map_err(|_| EMBEDDED)?;
    let status = response.status();
    if status.is_success() || status.as_u16() == 410 {
        return broker_result(status.as_u16(), "");
    }
    let mut message = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| EMBEDDED)? {
        message.extend_from_slice(&chunk);
    }
    broker_result(status.as_u16(), std::str::from_utf8(&message).unwrap_or(""))
}

// Fixed HTTP/1.0 requests over a dedicated SSH channel. Never listen on a
// local port or send the account credential outside that channel.
fn legacy_request(
    session: &Session,
    deadline: sftp::Deadline,
    port: u16,
    token: &str,
    request: Control,
) -> Result<Outcome, ReadError> {
    if !valid_control_token(token) {
        return Ok(Err(REJECTED));
    }
    sftp::set_timeout(session, deadline)?;
    let mut channel = session.channel_direct_tcpip("127.0.0.1", port, None)
        .map_err(|e| sftp::transport_error(&e))?;
    let (method, path, body) = request.broker();
    let headers = format!(
        "{method} {path} HTTP/1.0\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len(),
    );
    channel.write_all(headers.as_bytes()).map_err(|_| ReadError::Transport)?;
    channel.write_all(&body).map_err(|_| ReadError::Transport)?;
    http_result(channel)
}

fn http_result(mut channel: impl Read) -> Result<Outcome, ReadError> {
    let mut raw = Vec::new();
    channel
        .read_to_end(&mut raw)
        .map_err(|_| ReadError::Transport)?;
    let text = std::str::from_utf8(&raw).map_err(|_| ReadError::InvalidText)?;
    let (headers, body) = text.split_once("\r\n\r\n").ok_or(ReadError::InvalidText)?;
    let mut line = headers.lines().next().unwrap_or("").split_ascii_whitespace();
    if !matches!(line.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(ReadError::InvalidText);
    }
    let status = line.next().and_then(|code| code.parse().ok()).ok_or(ReadError::InvalidText)?;
    Ok(broker_result(status, body))
}

fn signed(
    session: &Session,
    deadline: sftp::Deadline,
    key: Installation,
    request: Control,
) -> Result<Outcome, ReadError> {
    let files = session.sftp().map_err(|e| sftp::transport_error(&e))?;
    let home = sftp::home(session, &files, deadline)?;
    let executable = key.executable(&home);
    let id = request.id.to_string();
    let command = |action: &str, data: &[u8]| {
        key.authenticated_channel(
            session, &files, &home, deadline,
            &executable, &["editor", action, &id], data, ssh2::ExtendedData::Merge,
        ).and_then(Installation::receipt)
    };
    let start = request.action == "start";
    let (exit, raw) = command(request.action, &request.signed_payload())?;
    if exit != 0 {
        let reason = std::str::from_utf8(&raw).unwrap_or("").trim();
        return Ok(match reason {
            "The galaris-exec installation is not active" if exit == 1 && request.action == "stop" => Ok(()),
            "Retained session target cannot change" => Err("code_editor_profile_conflict"),
            "Retained profile quota reached; administrator cleanup is required" => Err("code_editor_profile_limit"),
            "Editor session quota reached" => Err("code_editor_busy"),
            _ if start => Err(START_FAILED),
            _ => Err(UNAVAILABLE),
        });
    }
    let Ok(receipt) = serde_json::from_slice::<Value>(&raw) else {
        return Ok(Err(UNAVAILABLE));
    };
    if receipt == json!({"available":false}) {
        return Ok(if request.action == "stop" { Ok(()) } else { Err("gone") });
    }
    if !start {
        return Ok(if receipt == json!({"available":true}) { Ok(()) } else { Err(UNAVAILABLE) });
    }
    if receipt != json!({"state":"starting"}) {
        return Ok(Err(START_FAILED));
    }
    loop {
        // The helper waits for its socket before acknowledging startup.
        // Retry only while the same editor supervisor still holds its lease.
        let channel = key.authenticated_channel(
            session,
            &files,
            &home,
            deadline,
            &executable,
            &["editor", "proxy", &id],
            b"",
            ssh2::ExtendedData::Ignore,
        )?;
        match health(channel) {
            Ok(()) => return Ok(Ok(())),
            Err(ReadError::Transport) => {}
            Err(error) => return Err(error),
        }
        // Do not renew a lease merely because a failed health check was
        // retried. The supervisor removes it on exit or cancellation.
        let lease = key
            .directory(&home)
            .join("sessions")
            .join(&id)
            .join("lease");
        match files.lstat(&lease) {
            Ok(stat) if stat.is_file() => {}
            Err(error) if !sftp::missing(&error) => return Err(sftp::transport_error(&error)),
            _ => return Ok(Err(START_FAILED)),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn health(mut channel: Channel) -> Result<(), ReadError> {
    let mut ok = [0; 3];
    channel.read_exact(&mut ok).map_err(|_| ReadError::Transport)?;
    if &ok != b"OK\n" {
        return Err(ReadError::InvalidText);
    }
    channel.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .map_err(|_| ReadError::Transport)?;
    let mut response = [0; 13];
    channel.read_exact(&mut response).map_err(|_| ReadError::Transport)?;
    if &response == b"HTTP/1.1 200 " || &response == b"HTTP/1.0 200 " {
        Ok(())
    } else {
        Err(ReadError::InvalidText)
    }
}

#[cfg(test)]
#[path = "tests/editor/mod.rs"]
mod tests;
