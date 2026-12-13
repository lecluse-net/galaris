//! Reply and forward never trust headers supplied by the caller. Re-read the
//! original over IMAP before submission and verify the same receipt and rights.
use super::*;

#[derive(PartialEq, Eq)]
pub(in crate::bridge::mail::agent) struct Origin {
    grant: read::Grant,
    content: Value,
    quote: bool,
}

impl Origin {
    pub(in crate::bridge::mail::agent) async fn admit(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        account: &crate::app::services::native_capabilities::mail::Account,
        fingerprint: &str,
        filters: &Value,
        protocol: &Value,
        allowed: &[String],
        quote: bool,
    ) -> Result<Self, InferenceError> {
        if !allowed.is_empty() && !allowed.iter().any(|s| s.eq_ignore_ascii_case("INBOX")) {
            return Err(DENY);
        }
        let permission = Read::Get.admit(tx, agent).await?;
        if permission
            .select(&json!({"service_code":account.code,"account_email":account.email}))?
            .id
            != account.id
        {
            return Err(DENY);
        }
        let request = imap::search::Body::new(
            json!({"message_ref":filters["message_ref"],"body_limit":50000}),
            protocol,
            format!("{}://account/{}/", account.code, account.id),
        )
        .map_err(|_| DENY)?;
        let grant = read::Grant::admit(tx, agent, account, fingerprint, request).await?;
        if !grant.receipt.authorized {
            return Err(DENY);
        }
        let content:Value=sqlx::query_scalar("SELECT content FROM mail_inbound_receipts WHERE id=$1 AND read_at IS NOT NULL
            AND content->>'ref'=message_ref AND content->>'message_id' IS NOT DISTINCT FROM summary->>'message_id'
            AND content->>'from_address'=sender_address AND content->>'subject'=subject
            AND content->>'body_start'='0' AND jsonb_typeof(content->'body')='string'")
        .bind(grant.receipt.id).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENY)?;
        if quote && !content["next_body_offset"].is_null() && content["body_end"] != 50000 {
            return Err(InferenceError::InvalidRequest(
                "Read the first 50000 characters using mail_get before forwarding.",
            ));
        }
        Ok(Self {
            grant,
            content,
            quote,
        })
    }

    pub(in crate::bridge::mail::agent) async fn verify(
        &self,
        settings: imap::Settings,
    ) -> Result<(), InferenceError> {
        let current = self.grant.read(settings).await.ok_or(DENY)?;
        if [
            "ref",
            "subject",
            "from_address",
            "message_id",
            "date",
            "to_addresses",
            "cc_addresses",
            "reply_to_addresses",
            "references",
        ]
        .iter()
        .any(|key| current[*key] != self.content[*key])
            || self.quote && current["body"] != self.content["body"]
        {
            return Err(DENY);
        }
        Ok(())
    }

    pub(super) fn compose(&self, op: Change, mut filters: Value, email: &str) -> Option<Message> {
        let subject = self.content["subject"].as_str()?;
        let prefix = subject
            .split_once(':')
            .map(|(prefix, _)| prefix.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let addresses =
            |field: &str| serde_json::from_value::<Vec<String>>(self.content[field].clone()).ok();
        let sender = self.content["from_address"].as_str()?;
        let map = filters.as_object_mut()?;
        map.remove("message_ref")?;
        if map.contains_key("subject") || map.contains_key("reply_to") {
            return None;
        }
        match op {
            Change::Reply => {
                if ["to", "cc", "bcc"].iter().any(|k| map.contains_key(*k)) {
                    return None;
                }
                let mut to = addresses("reply_to_addresses")?;
                if to.is_empty() && !sender.is_empty() {
                    to.push(sender.to_owned())
                }
                if let Some(extra) = map.remove("additional_to").filter(|v| !v.is_null()) {
                    to.extend(serde_json::from_value::<Vec<String>>(extra).ok()?);
                }
                let mut cc = Vec::new();
                if let Some(value) = map.remove("reply_all")
                    && value.as_bool()?
                {
                    cc.extend(addresses("to_addresses")?);
                    cc.extend(addresses("cc_addresses")?);
                }
                for group in [&mut to, &mut cc] {
                    group.retain(|s| !s.trim().eq_ignore_ascii_case(email))
                }
                map.insert("to".into(), json!(to));
                map.insert("cc".into(), json!(cc));
                map.insert(
                    "subject".into(),
                    if prefix == "re" {
                        json!(subject)
                    } else {
                        json!(format!("Re: {subject}"))
                    },
                );
                let mut mail = Message::parse(filters, email)?;
                mail.thread(&self.content)?;
                Some(mail)
            }
            Change::Forward => {
                if let Some(value) = map.remove("include_original_attachments")
                    && value.as_bool()?
                {
                    return None;
                }
                if let Some(value) = map.remove("include_original")
                    && value.as_bool()? != self.quote
                {
                    return None;
                }
                if self.quote {
                    let date = self.content["date"].as_str().unwrap_or_default();
                    let to = addresses("to_addresses")?.join(", ");
                    let suffix = self.content["body"].as_str()?;
                    let body = map.get("body")?.as_str()?;
                    map.insert("body".into(),json!(format!("{body}\n\n---------- Forwarded message ----------\nFrom: {sender}\nDate: {date}\nSubject: {subject}\nTo: {to}\n\n{suffix}")));
                }
                map.insert(
                    "subject".into(),
                    if matches!(prefix.as_str(), "fw" | "fwd") {
                        json!(subject)
                    } else {
                        json!(format!("Fwd: {subject}"))
                    },
                );
                Message::parse(filters, email)
            }
            _ => None,
        }
    }
}
