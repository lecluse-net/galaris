//! The server derives replies and forwards from a consented, exact receipt.
//! Only the first preparation can fetch original content. A subsequent
//! approval validates the frozen MIME and the current grant independently.
use super::*;

#[derive(PartialEq, Eq)]
pub(in crate::bridge::mail::agent) struct Origin {
    grant: read::Grant,
    content: Value,
    quote: bool,
    pub(super) include_files: bool,
    pub(super) files: Vec<Attachment>,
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
        settings: &imap::Settings,
        scope: &DeliveryScope,
    ) -> Result<Self, InferenceError> {
        if !allowed.is_empty() && !allowed.iter().any(|s| s.eq_ignore_ascii_case("INBOX")) {
            return Err(DENY);
        }
        let request = imap::search::Body::new(
            json!({"message_ref":filters["message_ref"],"body_limit":i64::MAX}),
            protocol,
            format!("{}://account/{}/", account.code, account.id),
        )
        .map_err(|_| DENY)?;
        let mut grant = read::Grant::admit(
            tx,
            agent,
            account,
            fingerprint,
            request,
            true,
            scope.observe_missing.then_some(settings),
        )
        .await?;
        if grant.pending {
            return Err(DENY);
        }
        let include_files = filters["include_original_attachments"] == true;
        let frozen: Option<Vec<u8>> = if include_files {
            sqlx::query_scalar(
                "SELECT raw_message FROM public.mail_outbound_deliveries
                 WHERE agent_id=$1 AND connection_id=$2 AND idempotency_key=$3
                 AND delivery_kind='forward' AND raw_message IS NOT NULL
                 AND mcp_recovery_binding IS NOT NULL AND ($4::uuid IS NULL OR id=$4)",
            )
            .bind(agent)
            .bind(account.id)
            .bind(filters["idempotency_key"].as_str().ok_or(DENY)?)
            .bind(scope.expected)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| STORAGE)?
        } else {
            None
        };
        let mut files = Vec::new();
        let incomplete = grant
            .receipt
            .origin
            .as_ref()
            .is_none_or(|value| quote && !value["next_body_offset"].is_null());
        if incomplete || include_files && frozen.is_none() {
            if !scope.observe_missing {
                return Err(DENY);
            }
            // Read only after independent mail_get and processing consent.
            // One PEEK supplies both the complete quoted body and the files.
            let (content, original) = imap::search::read_with(
                settings.clone(),
                grant.request.clone(),
                move |body, flags, bytes| {
                    let content = imap::search::detail(body, flags, &bytes)?;
                    let files = if include_files {
                        original_files(&content, &bytes, false).ok_or(imap::Failure::Unavailable)?
                    } else {
                        Vec::new()
                    };
                    Ok((content, files))
                },
            )
            .await
            .map_err(|_| DENY)?;
            if !grant.matches(&content) {
                return Err(DENY);
            }
            files = original;
            grant.record(tx, &content).await.map_err(|_| STORAGE)?;
            grant = read::Grant::admit(tx, agent, account, fingerprint, grant.request, true, None)
                .await?;
        }
        let content = grant.receipt.origin.take().ok_or(DENY)?;
        if let Some(raw) = frozen {
            // The delivery claim subsequently authenticates the MIME bytes,
            // source reference, recipient set, current Work and configuration.
            files = original_files(&content, &raw, true).ok_or(DENY)?;
        }
        Ok(Self {
            grant,
            content,
            quote,
            include_files,
            files,
        })
    }

    pub(in crate::bridge::mail::agent) fn verify(&self) -> Result<(), InferenceError> {
        (self.grant.receipt.authorized && !self.grant.pending && self.grant.matches(&self.content))
            .then_some(())
            .ok_or(DENY)
    }

    pub(super) fn reference(&self) -> &str {
        &self.grant.request.reference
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
                mail.thread(&self.content);
                Some(mail)
            }
            Change::Forward => {
                if let Some(value) = map.remove("include_original_attachments")
                    && value.as_bool()? != self.include_files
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

// The original files follow any Work files in the outbound MIME. For a live
// message resolve only the specific MIME parts enumerated by the read grant.
fn original_files(content: &Value, bytes: &[u8], frozen: bool) -> Option<Vec<Attachment>> {
    let message = mail_parser::MessageParser::default().parse(bytes)?;
    let descriptions = content["attachments"].as_array()?;
    let mut files = Vec::with_capacity(descriptions.len());
    let first = if frozen {
        message.attachment_count().checked_sub(descriptions.len())?
    } else {
        0
    };
    for (index, item) in descriptions.iter().enumerate() {
        let part = if frozen {
            message.attachment(u32::try_from(first.checked_add(index)?).ok()?)?
        } else {
            let number = item["part_id"]
                .as_str()?
                .strip_prefix("part-")?
                .parse::<usize>()
                .ok()?;
            message.parts.get(number.checked_sub(1)?)?
        };
        let bytes = part.contents();
        if item["size"].as_u64()? != bytes.len() as u64 {
            return None;
        }
        let media_type = item["media_type"]
            .as_str()
            .filter(|s| {
                s.contains('/')
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/!#$&^_.+-".contains(&c))
            })
            .unwrap_or("application/octet-stream");
        files.push(Attachment {
            name: item["filename"].as_str()?.to_owned(),
            content: bytes.to_vec(),
            media_type: media_type.to_owned(),
        });
    }
    Some(files)
}
