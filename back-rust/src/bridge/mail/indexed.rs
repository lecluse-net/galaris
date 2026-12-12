//! Revalidate a retained, consented INBOX resource. A catalogue observation
//! never constitutes permission to read an account or process a new message.
use super::{administration, imap};
use crate::{
    app::{connection::runtime::ConnectionValues, services::management_read},
    core::params::crypto::Encryption,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use subtle::ConstantTimeEq;

#[cfg(test)]
pub(crate) use super::imap::fixture::serve_indexed;

#[derive(Deserialize)]
struct Message {
    mailbox: String,
    uid_validity: u32,
    uid: u32,
}

#[derive(FromRow)]
struct Receipt {
    service: i32,
    configuration_fingerprint: String,
    content: Value,
    #[sqlx(flatten)]
    values: ConnectionValues,
}

fn valid_part(content: Value, requested: &str) -> bool {
    #[derive(Deserialize)]
    struct Detail {
        body_start: u64,
        body_end: u64,
        body_total: u64,
        #[serde(default)]
        body: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
    }
    #[derive(Deserialize)]
    struct Attachment {
        part_id: String,
        #[serde(rename = "filename")]
        _filename: String,
        #[serde(rename = "size")]
        _size: u64,
        #[serde(rename = "uri")]
        _uri: String,
    }
    let Ok(data) = serde_json::from_value::<Detail>(content) else {
        return false;
    };
    data.body_start <= data.body_end
        && data.body_end <= data.body_total
        && (requested == "body.txt" || data.attachments.iter().any(|a| a.part_id == requested))
        && data.body.chars().count() as u64 <= data.body_total
}

pub(super) fn valid_account(params: &Value, protocol: &Value, values: &ConnectionValues) -> bool {
    let settings = if protocol["settings"]
        .as_object()
        .is_some_and(|map| !map.is_empty())
    {
        &protocol["settings"]
    } else {
        params
    };
    let map = &protocol["param_map"];
    let user = map["smtp_username"].as_str().unwrap_or("email_address");
    let password = map["smtp_password"].as_str().unwrap_or("password");
    let number = |value: &Value, min: u32, max: u32| {
        if value.is_null() || value == "" {
            return true;
        }
        let raw = value.to_string();
        value
            .as_str()
            .unwrap_or(&raw)
            .trim()
            .parse::<u32>()
            .is_ok_and(|v| (min..=max).contains(&v))
    };
    let minutes = map["poll_interval_minutes"]
        .as_str()
        .and_then(|key| params.get(key))
        .filter(|v| !v.is_null() && *v != "");
    let security = settings["smtp_security"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    !values.is_secret(user)
        && values.is_secret(password)
        && [&settings["smtp_host"], &params[user], &params[password]]
            .iter()
            .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        && matches!(security.as_str(), "" | "tls" | "starttls")
        && number(&settings["smtp_port"], 1, 65535)
        && number(&settings["max_attachment_mb"], 1, 25)
        && number(&settings["max_total_attachment_mb"], 1, 50)
        && minutes.map_or_else(
            || number(&settings["poll_interval_s"], 5, 86400),
            |v| number(v, 1, 1440),
        )
}

pub(crate) struct Probe {
    settings: imap::Settings,
    reference: Message,
    digest: Option<String>,
    attachment: Option<(String, imap::search::Body)>,
}

impl Probe {
    /// Keep the receipt generation and exact part selected by prepare().
    /// A valid body receipt cannot be used to fetch a different attachment.
    pub(crate) async fn attachment(self, part: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let (expected, body) = self.attachment?;
        if expected != part {
            return None;
        }
        imap::search::read_with(self.settings, body, move |body, _, bytes| {
            body.attachment(&bytes, &expected, max_bytes)
        })
        .await
        .ok()
    }

    pub(crate) async fn checksum(mut self) -> Option<String> {
        let digest = self.digest.take()?;
        self.readable().await.then_some(digest)
    }

    pub(crate) async fn readable(self) -> bool {
        imap::indexed_present(
            self.settings,
            self.reference.uid_validity,
            self.reference.uid,
        )
        .await
        .unwrap_or(false)
    }
}

fn authorizes_inbox(params: &Value, protocol: &Value) -> bool {
    allowed_mailboxes(params, protocol).is_some_and(|allowed| {
        allowed.is_empty() || allowed.iter().any(|s| s.eq_ignore_ascii_case("INBOX"))
    })
}

pub(super) fn allowed_mailboxes(params: &Value, protocol: &Value) -> Option<Vec<String>> {
    let name = protocol["param_map"]["allowed_mailboxes"]
        .as_str()
        .unwrap_or("allowed_mailboxes");
    let Some(value) = params[name].as_str().filter(|s| !s.trim().is_empty()) else {
        return Some(Vec::new());
    };
    let allowed: Vec<String> = if value.trim_start().starts_with('[') {
        serde_json::from_str(value).ok()?
    } else {
        value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    (allowed.len() <= 500
        && allowed
            .iter()
            .all(|s| !s.is_empty() && s.chars().count() <= 512 && !s.chars().any(char::is_control)))
    .then_some(allowed)
}

pub(super) fn consent(key: &Encryption, tool: Value, params: Value) -> Option<String> {
    let mut snapshot = json!({"tool":tool,"params":params,"classification":"ask",
        "reason":"Email processing requires consent unless its sender is already a contact"});
    snapshot.sort_all_objects();
    Some(hex::encode(key.authenticate(
        b"galaris-action-v1:",
        &serde_json::to_vec(&snapshot).ok()?,
    )))
}

/// The caller checks the human's live agent scope, Mail privilege, function
/// policy and catalogue binding in this snapshot and again after IMAP.
pub(crate) async fn prepare(
    db: &mut PgConnection,
    agent: i32,
    connection: i32,
    uri: &str,
    key: &Encryption,
) -> Result<Option<Probe>, sqlx::Error> {
    let Some((code, path)) = uri.split_once("://") else {
        return Ok(None);
    };
    let Some(indexed) = path.strip_prefix(&format!("account/{connection}/indexed/")) else {
        return Ok(None);
    };
    let mut parts = indexed.split('/');
    let (Some(reference), Some(generation), Some(part), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    let Some(message) = reference
        .strip_prefix("m1_")
        .filter(|s| s.len() <= 2048)
        .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
        .and_then(|bytes| serde_json::from_slice::<Message>(&bytes).ok())
        .filter(|m| m.uid > 0 && m.uid_validity > 0 && m.mailbox.eq_ignore_ascii_case("INBOX"))
    else {
        return Ok(None);
    };
    let Some(mut receipt)=sqlx::query_as::<_,Receipt>(
        "SELECT s.id AS service,r.configuration_fingerprint,r.content,s.connection_schema AS schema,s.global_params AS globals,
            COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                      FROM public.connection_params p WHERE p.connection_id=c.id),'{}') AS locals
         FROM public.mail_inbound_receipts r JOIN public.connections c ON c.id=r.connection_id AND c.active
         JOIN public.services s ON s.id=c.service_id
         WHERE r.agent_id=$1 AND c.agent_id=$1 AND c.id=$2 AND s.code=$3 AND r.message_ref=$4
           AND r.authorization_generation::text=$5 AND r.authorized_at IS NOT NULL
           AND r.configuration_fingerprint IS NOT NULL AND r.status NOT IN ('blocked','rejected')
           AND r.content->>'ref'=$4 AND r.content->>'body_format' IN ('plain','html-converted','empty')
           AND r.content IS NOT NULL"
    ).bind(agent).bind(connection).bind(code).bind(reference).bind(generation).fetch_optional(&mut *db).await?
    else{return Ok(None)};
    let digest = (part == "body.txt").then(|| {
        hex::encode(Sha256::digest(
            receipt.content["body"]
                .as_str()
                .unwrap_or_default()
                .as_bytes(),
        ))
    });
    if !valid_part(receipt.content, part) {
        return Ok(None);
    }
    let Some(tool) = management_read::mail_consent_tool(db, receipt.service).await? else {
        return Ok(None);
    };
    receipt.values.schema = tool["connection"].clone();
    let Some(params) = receipt.values.consent_parameters(key) else {
        return Ok(None);
    };
    if !authorizes_inbox(&params, &tool["mail"])
        || !valid_account(&params, &tool["mail"], &receipt.values)
    {
        return Ok(None);
    }
    let Ok(settings) = administration::configuration(&tool["mail"], &receipt.values, Some(key))
    else {
        return Ok(None);
    };
    let attachment = if part == "body.txt" {
        None
    } else {
        let settings = tool["mail"]["settings"]
            .as_object()
            .filter(|s| !s.is_empty())
            .map(|_| &tool["mail"]["settings"])
            .unwrap_or(&params);
        let Ok(body) =
            imap::search::Body::new(json!({"message_ref": reference}), settings, String::new())
        else {
            return Ok(None);
        };
        Some((part.to_owned(), body))
    };
    let Some(expected) = consent(key, tool, params) else {
        return Ok(None);
    };
    if !bool::from(
        expected
            .as_bytes()
            .ct_eq(receipt.configuration_fingerprint.as_bytes()),
    ) {
        return Ok(None);
    }
    Ok(Some(Probe {
        settings,
        reference: message,
        digest,
        attachment,
    }))
}
