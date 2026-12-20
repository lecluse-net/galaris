//! Revalidate a retained, consented INBOX resource. A catalogue observation
//! never constitutes permission to read an account or process a new message.
use super::{administration, imap};
use crate::{
    app::connection::runtime::{ConnectionValues, indexed_mail_account},
    core::params::crypto::Encryption,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use std::{collections::BTreeMap, sync::Arc};
use subtle::ConstantTimeEq;

#[cfg(test)]
pub(crate) use super::imap::fixture::serve_indexed;

#[derive(Clone, Deserialize)]
struct Message {
    mailbox: String,
    uid_validity: u32,
    uid: u32,
}

#[derive(FromRow)]
struct Receipt {
    message_ref: String,
    authorization_generation: i32,
    configuration_fingerprint: String,
    content: Value,
}

#[derive(Deserialize)]
struct Detail<'a> {
    body_start: u64,
    body_end: u64,
    body_total: u64,
    #[serde(default)]
    body: &'a str,
    #[serde(default, borrow)]
    attachments: Vec<Attachment<'a>>,
}

#[derive(Deserialize)]
struct Attachment<'a> {
    part_id: &'a str,
    #[serde(rename = "filename")]
    _filename: &'a str,
    #[serde(rename = "size")]
    _size: u64,
    #[serde(rename = "uri")]
    _uri: &'a str,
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
    settings: Arc<imap::Settings>,
    reference: Message,
    digest: Option<String>,
    attachment: Option<(String, imap::search::Body)>,
}

impl Probe {
    /// Keep the receipt generation and exact part selected during preparation.
    /// A valid body receipt cannot be used to fetch a different attachment.
    pub(crate) async fn attachment(self, part: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let (expected, body) = self.attachment?;
        if expected != part {
            return None;
        }
        imap::search::read_with(Arc::unwrap_or_clone(self.settings), body, move |body, _, bytes| {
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
            Arc::unwrap_or_clone(self.settings),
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

struct Target<'a> {
    uri: &'a str,
    code: &'a str,
    reference: &'a str,
    generation: i32,
    part: &'a str,
    message: Message,
}

impl<'a> Target<'a> {
    fn parse(connection: i32, uri: &'a str) -> Option<Self> {
        let (code, path) = uri.split_once("://")?;
        let indexed = path.strip_prefix(&format!("account/{connection}/indexed/"))?;
        let mut parts = indexed.split('/');
        let reference = parts.next()?;
        let raw_generation = parts.next()?;
        let generation = raw_generation.parse::<i32>().ok()?;
        let part = parts.next()?;
        if parts.next().is_some() || generation.to_string() != raw_generation {
            return None;
        }
        let encoded = reference.strip_prefix("m1_").filter(|s| s.len() <= 2048)?;
        let message = serde_json::from_slice::<Message>(&URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()?;
        if message.uid == 0 || message.uid_validity == 0 || !message.mailbox.eq_ignore_ascii_case("INBOX") {
            return None;
        }
        Some(Self { uri, code, reference, generation, part, message })
    }
}

/// One transient account binding per caller's snapshot. Only in-flight probes
/// share the transport settings. No mailbox, secret or grant survives the read.
struct Account {
    settings: Arc<imap::Settings>,
    limits: Value,
    expected: String,
}

impl Account {
    async fn load(
        db: &mut PgConnection,
        agent: i32,
        connection: i32,
        code: &str,
        key: &Encryption,
    ) -> Result<Option<Self>, sqlx::Error> {
        let Some((values, tool)) = indexed_mail_account(db, connection, agent, code).await? else {
            return Ok(None);
        };
        let Some(params) = values.consent_parameters(key) else {
            return Ok(None);
        };
        let protocol = &tool["mail"];
        if !authorizes_inbox(&params, protocol) || !valid_account(&params, protocol, &values) {
            return Ok(None);
        }
        let Ok(settings) = administration::configuration(protocol, &values, Some(key)) else {
            return Ok(None);
        };
        let source = protocol["settings"]
            .as_object()
            .filter(|s| !s.is_empty())
            .map(|_| &protocol["settings"])
            .unwrap_or(&params);
        let limits = json!({
            "max_total_attachment_mb": source["max_total_attachment_mb"],
            "max_attachment_mb": source["max_attachment_mb"],
        });
        Ok(consent(key, tool, params).map(|expected| Self {
            settings: Arc::new(settings),
            limits,
            expected,
        }))
    }

    fn detail<'a>(&self, receipt: &'a Receipt) -> Option<Detail<'a>> {
        if !bool::from(self.expected.as_bytes().ct_eq(receipt.configuration_fingerprint.as_bytes())) {
            return None;
        }
        let detail = Detail::deserialize(&receipt.content).ok()?;
        (detail.body_start <= detail.body_end
            && detail.body_end <= detail.body_total
            && detail.body.chars().count() as u64 <= detail.body_total)
            .then_some(detail)
    }

    fn probe(&self, detail: &Detail<'_>, target: &Target<'_>) -> Option<Probe> {
        let (digest, attachment) = if target.part == "body.txt" {
            (Some(hex::encode(Sha256::digest(detail.body.as_bytes()))), None)
        } else {
            if !detail.attachments.iter().any(|a| a.part_id == target.part) {
                return None;
            }
            let body = imap::search::Body::new(
                json!({"message_ref": target.reference}),
                &self.limits,
                String::new(),
            ).ok()?;
            (None, Some((target.part.to_owned(), body)))
        };
        Some(Probe {
            settings: self.settings.clone(),
            reference: target.message.clone(),
            digest,
            attachment,
        })
    }
}

/// Pair each reference with its own generation. Looking up the two sets
/// independently would allow a stale generation to match a different message.
async fn receipts(
    db: &mut PgConnection,
    agent: i32,
    connection: i32,
    code: &str,
    messages: &[(&str, i32)],
    lock: bool,
) -> Result<Vec<Receipt>, sqlx::Error> {
    let (references, generations): (Vec<_>, Vec<_>) = messages.iter().copied().unzip();
    let lock = if lock { " FOR SHARE OF r" } else { "" };
    sqlx::query_as(&format!(
        "SELECT r.message_ref,r.authorization_generation,r.configuration_fingerprint,r.content
         FROM unnest($4::text[],$5::integer[]) wanted(reference,generation)
         JOIN public.mail_inbound_receipts r ON r.connection_id=$2 AND r.agent_id=$1
           AND r.message_ref=wanted.reference AND r.authorization_generation=wanted.generation
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=r.agent_id
         JOIN public.services s ON s.id=c.service_id AND s.code=$3
         LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
           AND l.capability_kind='tool' AND l.function_name='mail_process'
         LEFT JOIN public.service_function_state g ON g.service_id=c.service_id
           AND g.capability_kind='tool' AND g.function_name='mail_process'
         WHERE r.authorized_at IS NOT NULL AND r.configuration_fingerprint IS NOT NULL
           AND r.status NOT IN ('blocked','rejected') AND r.content->>'ref'=r.message_ref
           AND r.content->>'body_format' IN ('plain','html-converted','empty')
           AND coalesce(l.state, CASE l.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
               g.state, CASE g.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,'ask') <> 'disabled'
         {lock}"
    ))
    .bind(agent)
    .bind(connection)
    .bind(code)
    .bind(&references)
    .bind(&generations)
    .fetch_all(db)
    .await
}

/// Return only the content that supplied the proof. Browser reads additionally
/// pin the receipt until commit. The provider call still takes place outside it.
pub(crate) async fn prepare_with_content(
    db: &mut PgConnection,
    agent: i32,
    connection: i32,
    uri: &str,
    key: &Encryption,
    lock: bool,
) -> Result<Option<(Probe, Value)>, sqlx::Error> {
    let Some(target) = Target::parse(connection, uri) else { return Ok(None) };
    let messages = [(target.reference, target.generation)];
    let Some(receipt) = receipts(db, agent, connection, target.code, &messages, lock).await?.pop()
    else { return Ok(None) };
    let Some(account) = Account::load(db, agent, connection, target.code, key).await? else {
        return Ok(None);
    };
    let probe = account.detail(&receipt).and_then(|detail| account.probe(&detail, &target));
    Ok(probe.map(|probe| (probe, receipt.content)))
}

/// The caller checks the human's live agent scope, Mail privilege and catalogue
/// binding in this snapshot and again after IMAP. Bound retained bodies even
/// when many catalogue locations refer to parts of the same messages.
pub(crate) async fn prepare_many(
    db: &mut PgConnection,
    agent: i32,
    entries: &[(i32, &str)],
    key: &Encryption,
) -> Result<BTreeMap<(i32, String), Probe>, sqlx::Error> {
    const BATCH: usize = 8;
    let mut groups = BTreeMap::new();
    for &(connection, uri) in entries {
        if let Some(target) = Target::parse(connection, uri) {
            groups.entry((connection, target.code))
                .or_insert_with(BTreeMap::new)
                .entry((target.reference, target.generation))
                .or_insert_with(Vec::new)
                .push(target);
        }
    }
    let mut probes = BTreeMap::new();
    for ((connection, code), targets) in groups {
        let mut account = None;
        let messages: Vec<_> = targets.keys().copied().collect();
        for batch in messages.chunks(BATCH) {
            let rows = receipts(db, agent, connection, code, batch, false).await?;
            if rows.is_empty() {
                continue;
            }
            if account.is_none() {
                account = Account::load(db, agent, connection, code, key).await?;
            }
            let Some(account) = &account else { break };
            for row in rows {
                let Some(detail) = account.detail(&row) else { continue };
                let Some(parts) = targets.get(&(row.message_ref.as_str(), row.authorization_generation))
                else { continue };
                for part in parts {
                    if let Some(probe) = account.probe(&detail, part) {
                        probes.insert((connection, part.uri.to_owned()), probe);
                    }
                }
            }
        }
    }
    Ok(probes)
}
