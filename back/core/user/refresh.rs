//! Browser refresh rotation over a transaction owned by the authentication adapter.

use std::io::{BufRead, Write};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use galaris_runtime_protocol::{receive, send};
use ring::{digest, hmac};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct RotationRequest {
    token: String,
    secret: String,
    grace_micros: i64,
}

#[derive(Deserialize)]
struct SessionLookup {
    session: Option<SessionSnapshot>,
}

#[derive(Deserialize)]
struct SessionSnapshot {
    expires_in_micros: i64,
    revoked_age_micros: Option<i64>,
}

pub(super) enum SessionState {
    Expired,
    Replay,
    CheckReplacement,
    CheckOwner,
}

pub(super) fn session_state(
    expires_in_micros: i64,
    revoked_age_micros: Option<i64>,
    grace_micros: i64,
) -> SessionState {
    if expires_in_micros <= 0 {
        return SessionState::Expired;
    }
    match revoked_age_micros {
        Some(age) if age > grace_micros => SessionState::Replay,
        Some(_) => SessionState::CheckReplacement,
        None => SessionState::CheckOwner,
    }
}

#[derive(Deserialize)]
struct GraceEvidence {
    active_owner: bool,
    replacement_exists: bool,
}

#[derive(Deserialize)]
struct OwnerEvidence {
    active_owner: bool,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: RotationRequest =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid refresh request")?;
    send(
        output,
        json!({"kind": "lookup", "token_hash": hash(&request.token)}),
    )?;
    let lookup: SessionLookup =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid refresh lookup")?;
    let Some(session) = lookup.session else {
        return send(output, json!({"kind": "unknown"}));
    };
    let decision = match session_state(
        session.expires_in_micros,
        session.revoked_age_micros,
        request.grace_micros,
    ) {
        SessionState::Expired => json!({"kind": "expired"}),
        SessionState::Replay => json!({"kind": "replay"}),
        SessionState::CheckReplacement => grace_result(&request, input, output)?,
        SessionState::CheckOwner => active_result(&request, input, output)?,
    };
    send(output, decision)
}

fn grace_result(
    request: &RotationRequest,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, &'static str> {
    let token = replacement(&request.secret, &request.token);
    send(
        output,
        json!({"kind": "inspect_replacement", "token_hash": hash(&token)}),
    )?;
    let evidence: GraceEvidence = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid refresh replacement evidence")?;
    if evidence.active_owner && evidence.replacement_exists {
        Ok(json!({"kind": "reuse", "token": token}))
    } else {
        Ok(json!({"kind": "replay"}))
    }
}

fn active_result(
    request: &RotationRequest,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, &'static str> {
    send(output, json!({"kind": "inspect_owner"}))?;
    let evidence: OwnerEvidence =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid refresh owner evidence")?;
    if !evidence.active_owner {
        return Ok(json!({"kind": "inactive"}));
    }
    let token = replacement(&request.secret, &request.token);
    Ok(json!({"kind": "rotate", "token_hash": hash(&token), "token": token}))
}

pub(super) fn hash(token: &str) -> String {
    hex::encode(digest::digest(&digest::SHA256, token.as_bytes()))
}

pub(super) fn replacement(secret: &str, token: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut signature = hmac::Context::with_key(&key);
    signature.update(b"galaris-refresh:");
    signature.update(token.as_bytes());
    URL_SAFE_NO_PAD.encode(signature.sign().as_ref())
}
