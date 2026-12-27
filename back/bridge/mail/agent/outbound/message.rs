//! Keep blind recipients out of the signed MIME. The SMTP envelope is built
//! from the normalized, approved recipient vectors, never parsed from headers.
use super::attachments::Attachment;
use crate::bridge::mail::smtp::wire_address;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(super) const VERSION: &str = "galaris-ai-v1";
const PLAIN: &str = "---\nCe message a été envoyé par un agent d'intelligence artificielle via Galaris.\nThis message was sent by an artificial intelligence agent via Galaris.";
const HTML: &str = "<hr><p data-galaris-ai-disclosure=\"galaris-ai-v1\">Ce message a été envoyé par un agent d’intelligence artificielle via Galaris.<br>This message was sent by an artificial intelligence agent via Galaris.</p>";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    to: Vec<String>,
    cc: Option<Vec<String>>,
    bcc: Option<Vec<String>>,
    subject: String,
    body: String,
    html_body: Option<String>,
    reply_to: Option<String>,
    attachment_uris: Option<Vec<String>>,
    idempotency_key: String,
}
pub(in crate::bridge::mail) struct Message {
    in_reply_to: Option<String>,
    references: Vec<String>,
    pub attachment_uris: Vec<String>,
    pub attachments: Vec<Attachment>,
    pub key: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub sender: String,
    pub recipients: Vec<String>,
    pub subject: String,
    pub body: String,
    pub html: Option<String>,
    reply_to: Option<String>,
}

fn address(raw: &str) -> Option<String> {
    let addr = crate::core::user::normalized_email(raw)?;
    wire_address(&addr)
}

fn addresses(list: Vec<String>) -> Option<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in list {
        let addr = address(&raw)?;
        if seen.insert(addr.to_ascii_lowercase()) {
            out.push(addr)
        }
    }
    Some(out)
}

// Python's json.dumps(sort_keys=True, ensure_ascii=False) separates items
// with one space. Preserve this spelling for historical idempotency keys.
struct FingerprintFormat;
impl serde_json::ser::Formatter for FingerprintFormat {
    fn begin_array_value<W: std::io::Write + ?Sized>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: std::io::Write + ?Sized>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        self.begin_array_value(w, first)
    }
    fn begin_object_value<W: std::io::Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b": ")
    }
}

impl Message {
    pub fn parse(raw: Value, sender: &str) -> Option<Self> {
        let input: Input = serde_json::from_value(raw).ok()?;
        let key = input.idempotency_key;
        let subject = input.subject.trim().to_owned();
        if key.chars().count() > 128
            || key.trim().is_empty()
            || key.contains('\0')
            || subject.contains(['\0', '\r', '\n'])
        {
            return None;
        }
        let to = addresses(input.to)?;
        let cc = addresses(input.cc.unwrap_or_default())?;
        let bcc = addresses(input.bcc.unwrap_or_default())?;
        let recipients = addresses(to.iter().chain(&cc).chain(&bcc).cloned().collect())?;
        if recipients.is_empty() {
            return None;
        }
        let reply_to = match input.reply_to.filter(|s| !s.is_empty()) {
            Some(s) => Some(address(&s)?),
            None => None,
        };
        Some(Self {
            attachment_uris: input.attachment_uris.unwrap_or_default(),
            attachments: vec![],
            in_reply_to: None,
            references: Vec::new(),
            key,
            to,
            cc,
            bcc,
            sender: crate::core::user::normalized_email(sender)?,
            recipients,
            subject,
            body: input.body.replace('\0', ""),
            html: input.html_body.map(|s| s.replace('\0', "")),
            reply_to,
        })
    }

    pub fn message_id(&self, id: uuid::Uuid) -> String {
        let domain = wire_address(&self.sender)
            .and_then(|a| a.rsplit_once('@').map(|(_, domain)| domain.to_owned()))
            .unwrap_or_default();
        let value = format!("<galaris-{id}@{domain}>");
        // rfc_message_id is varchar(255). The unique ID doesn't need to
        // reproduce the sender domain when it cannot fit in that column.
        if domain.is_empty() || value.len() > 255 {
            format!("<galaris-{id}@[127.0.0.1]>")
        } else {
            value
        }
    }

    pub fn thread(&mut self, source: &Value) {
        // A message ID is indivisible. A continuation line needs a leading
        // space and its final CRLF. Keep every independently usable ID.
        let valid = |id: &&str| {
            id.len() <= 997
                && id
                    .strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .is_some_and(|s| {
                        !s.is_empty()
                            && !s.contains(['<', '>'])
                            && !s.chars().any(|c| c.is_whitespace() || c.is_control())
                    })
        };
        self.in_reply_to = source["message_id"]
            .as_str()
            .filter(valid)
            .map(str::to_owned);
        self.references = source["references"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(valid)
            .map(str::to_owned)
            .chain(self.in_reply_to.iter().cloned())
            .collect();
    }

    pub fn fingerprint(&self) -> Option<String> {
        use serde::Serialize;
        let mut data = json!({"to":self.to,"cc":self.cc,"bcc":self.bcc,"subject":self.subject,
            "body":self.body,"html_body":self.html,"reply_to":self.reply_to,"in_reply_to":self.in_reply_to,
            "references":self.references,"attachments":self.attachments.iter().map(Attachment::fingerprint).collect::<Vec<_>>(),"ai_disclosure_version":VERSION});
        data.sort_all_objects();
        let mut bytes = Vec::new();
        data.serialize(&mut serde_json::Serializer::with_formatter(
            &mut bytes,
            FingerprintFormat,
        ))
        .ok()?;
        Some(hex::encode(Sha256::digest(bytes)))
    }

    pub(super) fn build(&self, id: &str) -> Vec<u8> {
        self.render(id, true)
    }

    /// Release decoded attachments before the SMTP and archive round trips.
    pub(in crate::bridge::mail) fn into_human_submission(
        self, id: &str,
    ) -> (String, Vec<String>, axum::body::Bytes) {
        let mime = axum::body::Bytes::from(self.render(id, false));
        (self.sender, self.recipients, mime)
    }

    fn render(&self, id: &str, agent: bool) -> Vec<u8> {
        let mut raw = format!(
            "From: {}\r\nTo: {}\r\n",
            wire_address(&self.sender)
                .as_deref()
                .unwrap_or(&self.sender),
            self.to.join(",\r\n ")
        );
        if !self.cc.is_empty() {
            raw.push_str(&format!("Cc: {}\r\n", self.cc.join(",\r\n ")))
        }
        if let Some(addr) = &self.reply_to {
            raw.push_str(&format!("Reply-To: {addr}\r\n"))
        }
        if let Some(id) = &self.in_reply_to {
            header_ids(&mut raw, "In-Reply-To", std::slice::from_ref(id));
        }
        if !self.references.is_empty() {
            header_ids(&mut raw, "References", &self.references);
        }
        raw.push_str("Subject: ");
        let mut next = self.subject.as_str();
        while !next.is_empty() {
            let mut end = next.len().min(42);
            while !next.is_char_boundary(end) {
                end -= 1
            }
            raw.push_str(&format!("=?utf-8?B?{}?=", STANDARD.encode(&next[..end])));
            next = &next[end..];
            if !next.is_empty() {
                raw.push_str("\r\n ")
            }
        }
        raw.push_str(&format!(
            "\r\nDate: {}\r\nMessage-ID: {id}\r\nMIME-Version: 1.0\r\n",
            chrono::Utc::now().to_rfc2822()
        ));
        let mixed = (!self.attachments.is_empty())
            .then(|| format!("=_galaris_{}", uuid::Uuid::new_v4().simple()));
        if let Some(boundary) = &mixed {
            raw.push_str(&format!(
                "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n"
            ));
        }
        let plain = if agent {
            format!("{}\n\n{PLAIN}\n", self.body.trim_end())
        } else {
            self.body.clone()
        };
        if let Some(html) = &self.html {
            let boundary = format!("=_galaris_{}", uuid::Uuid::new_v4().simple());
            raw.push_str(&format!("Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n"));
            part(&mut raw, "plain", &plain);
            raw.push_str(&format!("--{boundary}\r\n"));
            let html = html.trim_end();
            if agent {
                let index = html
                    .to_ascii_lowercase()
                    .find("</body>")
                    .unwrap_or(html.len());
                part(
                    &mut raw,
                    "html",
                    &format!("{}\n{HTML}\n{}", &html[..index], &html[index..]),
                );
            } else {
                part(&mut raw, "html", html);
            }
            raw.push_str(&format!("--{boundary}--\r\n"));
        } else {
            part(&mut raw, "plain", &plain)
        }
        if let Some(boundary) = mixed {
            for file in &self.attachments {
                let name = filename_parameter(&file.name);
                let mime = &file.media_type;
                raw.push_str(&format!("--{boundary}\r\nContent-Type: {mime}\r\nContent-Disposition: attachment;\r\n {name}\r\nContent-Transfer-Encoding: base64\r\n\r\n"));
                for chunk in file.content.chunks(57) {
                    raw.push_str(&STANDARD.encode(chunk));
                    raw.push_str("\r\n");
                }
            }
            raw.push_str(&format!("--{boundary}--\r\n"));
        }
        raw.into_bytes()
    }
}

fn header_ids(raw: &mut String, field: &str, ids: &[String]) {
    raw.push_str(field);
    raw.push(':');
    if field.len() + 2 + ids[0].len() > 998 {
        raw.push_str("\r\n");
    }
    raw.push(' ');
    raw.push_str(&ids.join("\r\n "));
    raw.push_str("\r\n");
}

fn filename_parameter(name: &str) -> String {
    // RFC 2231 continuations preserve all bytes without exceeding the
    // SMTP DATA line length. Never split a percent escape in the middle.
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    if encoded.len() + " filename*=utf-8''".len() <= 998 {
        return format!("filename*=utf-8''{encoded}");
    }
    let mut result = String::new();
    let mut next = encoded.as_str();
    let mut index = 0;
    while !next.is_empty() {
        if index != 0 {
            result.push_str(";\r\n ");
        }
        let charset = if index == 0 { "utf-8''" } else { "" };
        let prefix = format!("filename*{index}*={charset}");
        let mut end = next.len().min(998 - 2 - prefix.len());
        while next[..end].ends_with('%')
            || next[..end].as_bytes().iter().rev().nth(1) == Some(&b'%')
        {
            end -= 1;
        }
        result.push_str(&prefix);
        result.push_str(&next[..end]);
        next = &next[end..];
        index += 1;
    }
    result
}

fn part(raw: &mut String, kind: &str, body: &str) {
    raw.push_str(&format!(
        "Content-Type: text/{kind}; charset=\"utf-8\"\r\nContent-Transfer-Encoding: base64\r\n\r\n"
    ));
    let body = body
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n");
    for chunk in body.as_bytes().chunks(57) {
        raw.push_str(&STANDARD.encode(chunk));
        raw.push_str("\r\n");
    }
}

#[test]
fn long_messages_fold_without_losing_recipients_references_or_attachment_names() {
    use mail_parser::MimeHeaders;
    let recipients = (0..51)
        .map(|id| format!("test{id}@example.org"))
        .collect::<Vec<_>>();
    let subject = "é".repeat(1001);
    let name = format!("{}.txt", "a".repeat(1000));
    let mut message = Message::parse(
        json!({
            "to":recipients, "subject":subject, "body":"b".repeat(500_001),
            "idempotency_key":"é".repeat(128), "bcc":["hidden@example.org"]
        }),
        "élève@example.org",
    )
    .unwrap();
    let mut references = (0..51)
        .map(|i| format!("<{i}@example.org>"))
        .collect::<Vec<_>>();
    references.push("<evil\r\nBcc: other@example.org>".into());
    message.thread(&json!({"references":references, "message_id":format!("<{}@example.org>", "x".repeat(980))}));
    assert_eq!(message.references.len(), 52);
    message.attachments.push(Attachment {
        name: name.clone(),
        content: vec![1, 2, 3],
        media_type: "application/octet-stream".into(),
    });
    let raw = message.build("<id@example.org>");
    assert!(
        raw.split_inclusive(|c| *c == b'\n')
            .all(|line| line.len() <= 1000)
    );
    let mime = mail_parser::MessageParser::default().parse(&raw).unwrap();
    assert_eq!(mime.subject(), Some(subject.as_str()));
    assert_eq!(mime.to().unwrap().iter().count(), 51);
    assert!(mime.bcc().is_none());
    assert!(mime.body_text(0).unwrap().starts_with(&"b".repeat(500_001)));
    assert_eq!(
        mime.attachment(0).unwrap().attachment_name(),
        Some(name.as_str())
    );
}
