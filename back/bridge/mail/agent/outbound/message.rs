//! Keep blind recipients out of the signed MIME. The SMTP envelope is built
//! from the normalized, approved recipient vectors, never parsed from headers.
use super::attachments::Attachment;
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
    let (user, domain) = addr.split_once('@')?;
    if !user.is_ascii()
        || !domain
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return None;
    }
    Some(addr)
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
        if key.len() > 128
            || !key.as_bytes().first()?.is_ascii_alphanumeric()
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
            || subject.chars().count() > 998
            || subject.chars().any(char::is_control)
            || input.body.chars().count() > 500_000
            || input
                .html_body
                .as_ref()
                .is_some_and(|s| s.chars().count() > 500_000)
        {
            return None;
        }
        let to = addresses(input.to)?;
        let cc = addresses(input.cc.unwrap_or_default())?;
        let bcc = addresses(input.bcc.unwrap_or_default())?;
        let recipients = addresses(to.iter().chain(&cc).chain(&bcc).cloned().collect())?;
        if recipients.is_empty() || recipients.len() > 50 {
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
            sender: address(sender)?,
            recipients,
            subject,
            body: input.body.replace('\0', ""),
            html: input.html_body.map(|s| s.replace('\0', "")),
            reply_to,
        })
    }

    pub fn thread(&mut self, source: &Value) -> Option<()> {
        let valid = |id: &str| {
            id.len() <= 255
                && id.starts_with('<')
                && id.ends_with('>')
                && id.bytes().all(|c| c.is_ascii_graphic())
        };
        let mut refs: Vec<String> = serde_json::from_value(source["references"].clone()).ok()?;
        if let Some(id) = source["message_id"].as_str() {
            self.in_reply_to = Some(id.to_owned());
            refs.push(id.to_owned());
        }
        refs.drain(..refs.len().saturating_sub(50));
        if refs.iter().any(|id| !valid(id)) {
            return None;
        }
        self.references = refs;
        Some(())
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
            self.sender,
            self.to.join(",\r\n ")
        );
        if !self.cc.is_empty() {
            raw.push_str(&format!("Cc: {}\r\n", self.cc.join(",\r\n ")))
        }
        if let Some(addr) = &self.reply_to {
            raw.push_str(&format!("Reply-To: {addr}\r\n"))
        }
        if let Some(id) = &self.in_reply_to {
            raw.push_str(&format!("In-Reply-To: {id}\r\n"));
        }
        if !self.references.is_empty() {
            raw.push_str(&format!(
                "References: {}\r\n",
                self.references.join("\r\n ")
            ))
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
                let name: String = file
                    .name
                    .bytes()
                    .map(|b| {
                        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
                            char::from(b).to_string()
                        } else {
                            format!("%{b:02X}")
                        }
                    })
                    .collect();
                let mime = if agent {
                    "application/json"
                } else {
                    "application/octet-stream"
                };
                raw.push_str(&format!("--{boundary}\r\nContent-Type: {mime}\r\nContent-Disposition: attachment;\r\n filename*=utf-8''{name}\r\nContent-Transfer-Encoding: base64\r\n\r\n"));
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
