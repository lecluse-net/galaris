//! Control a Code session only on its already resolved, pinned Console.
mod endpoint;
pub(crate) use endpoint::{EditorEndpoint, EditorStream};

use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sqlx::PgConnection;
use ssh2::{Channel, Session};
use uuid::Uuid;

use super::super::{native, sftp};
use super::{BoundConsole, ReadError};
use crate::core::http::AppState;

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

impl BoundConsole {
    pub(crate) async fn editor(
        &self,
        db: &mut PgConnection,
        state: &AppState,
        id: Uuid,
        verb: &str,
        payload: Value,
    ) -> Outcome {
        let endpoint = self.editor_endpoint(db, state, id).await?;
        self.control_editor(endpoint, id, verb, payload).await
    }

    pub(crate) async fn control_editor(
        &self,
        endpoint: EditorEndpoint,
        id: Uuid,
        verb: &str,
        payload: Value,
    ) -> Outcome {
        let request = Control::new(id, verb, payload)?;
        if self.embedded() {
            return embedded(request, endpoint.credential.as_deref().ok_or(REJECTED)?).await;
        }
        sftp::with_session_for(
            self.credentials.clone(),
            Duration::from_secs(110),
            move |session, deadline| {
                if let Some(key) = endpoint.key {
                    signed(session, deadline, key, request)
                } else {
                    let port = endpoint.port.ok_or(ReadError::InvalidConfiguration)?;
                    let token = endpoint.credential.ok_or(ReadError::InvalidConfiguration)?;
                    legacy_request(session, deadline, port, &token, request)
                }
            },
        )
        .await
        .map_err(|_| EXTERNAL)?
    }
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
        .timeout(Duration::from_secs(60))
        .build().map_err(|_| EMBEDDED)?;
    let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| UNAVAILABLE)?;
    let mut response = client.request(method, format!("http://code-executor:8766{path}"))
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
        if message.len() + chunk.len() > 1024 {
            return Err(UNAVAILABLE);
        }
        message.extend_from_slice(&chunk);
    }
    broker_result(status.as_u16(), std::str::from_utf8(&message).unwrap_or(""))
}

// Fixed HTTP/1.0 requests over a dedicated SSH channel. Never listen on a
// local port or send the account credential outside that channel.
fn legacy_request(
    session: &Session, deadline: Instant, port: u16, token: &str, request: Control,
) -> Result<Outcome, ReadError> {
    if token.is_empty() || !token.bytes().all(|c| c.is_ascii_graphic()) {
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
    session.set_timeout(60_000);
    channel.write_all(headers.as_bytes()).map_err(|_| ReadError::Transport)?;
    channel.write_all(&body).map_err(|_| ReadError::Transport)?;
    http_result(channel)
}

fn http_result(channel: impl Read) -> Result<Outcome, ReadError> {
    let mut raw = Vec::new();
    channel.take(16_385).read_to_end(&mut raw).map_err(|_| ReadError::Transport)?;
    if raw.len() > 16_384 {
        return Err(ReadError::TooLarge);
    }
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
    session: &Session, deadline: Instant, key: native::Installation, request: Control,
) -> Result<Outcome, ReadError> {
    let files = session.sftp().map_err(|e| sftp::transport_error(&e))?;
    let home = sftp::home(session, &files, deadline)?;
    let executable = key.executable(&home);
    let id = request.id.to_string();
    let command = |action: &str, data: &[u8], seconds: u64| {
        key.authenticated_channel(
            session, &files, &home, deadline.min(Instant::now() + Duration::from_secs(seconds)),
            &executable, &["editor", action, &id], data,
        ).and_then(native::Installation::receipt)
    };
    let start = request.action == "start";
    let (exit, raw) = command(request.action, &request.signed_payload(), if start { 45 } else { 15 })?;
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
    let until = deadline.min(Instant::now() + Duration::from_secs(45));
    while Instant::now() < until {
        let attempt = until.min(Instant::now() + Duration::from_secs(5));
        let channel = key.authenticated_channel(
            session, &files, &home, attempt, &executable, &["editor", "proxy", &id], b"",
        );
        if channel.and_then(health).is_ok() {
            return Ok(Ok(()));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // Keep the profile for a subsequent attempt, but release this lease.
    let _ = command("stop", b"false", 15);
    Ok(Err(START_FAILED))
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
        Err(ReadError::Transport)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_commands_bind_the_session_and_only_discard_explicitly() {
        let id = Uuid::new_v4();
        let data = json!({"home":"/home/example","root":"/home/example/repo","mode":"read"});
        let open = Control::new(id, "open", data.clone()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&open.signed_payload()).unwrap(),
            json!({"root":"/home/example/repo","mode":"read"})
        );
        let (_, path, body) = open.broker();
        assert_eq!(path, "/sessions");
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["session"], json!(id));
        assert_eq!(body["home"], data["home"]);
        for discard in [false, true] {
            let stop = Control::new(id, "stop", json!(discard)).unwrap();
            assert_eq!(stop.signed_payload(), discard.to_string().into_bytes());
            let (method, path, _) = stop.broker();
            assert_eq!(method, "DELETE");
            let suffix = if discard { "?discard=true" } else { "" };
            assert_eq!(path, format!("/sessions/{id}{suffix}"));
        }
        assert!(Control::new(id, "stop", json!("true")).is_err());
        assert!(Control::new(id, "proxy", Value::Null).is_err());
    }

    #[test]
    fn broker_uses_only_known_errors_and_bounds_untrusted_responses() {
        for (status, body, result) in [
            (204, "", Ok(())),
            (410, "expired", Err("gone")),
            (503, "Editor update in progress", Err("code_editor_updating")),
            (502, "synthetic private output", Err(UNAVAILABLE)),
        ] {
            let response = format!("HTTP/1.0 {status} Response\r\n\r\n{body}");
            assert_eq!(http_result(response.as_bytes()), Ok(result));
        }
        assert_eq!(http_result(&[b'x'; 16_385][..]), Err(ReadError::TooLarge));
    }
}
