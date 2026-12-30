use super::*;
use chrono::NaiveDate;
use serde::Deserialize;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::bridge::mail) struct Query {
    pub(super) mailbox: String,
    pub(super) limit: usize,
    criteria: Vec<String>,
    cursor: Option<Cursor>,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Cursor {
    m: String,
    v: u32,
    b: u32,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Filters {
    mailbox: Option<String>,
    text: String,
    subject: String,
    from_address: String,
    to_address: String,
    since: Option<NaiveDate>,
    before: Option<NaiveDate>,
    unread: Option<bool>,
    flagged: Option<bool>,
    has_attachments: Option<bool>,
    limit: Option<i64>,
    cursor: Option<String>,
}

impl Query {
    pub(in crate::bridge::mail) fn parse(args: Value, allowed: &[String]) -> Result<Self, Failure> {
        let filters: Filters = serde_json::from_value(args).map_err(|_| Failure::Configuration)?;
        let mailbox = filters.mailbox.unwrap_or_else(|| "INBOX".to_owned());
        if mailbox.is_empty()
            || !allowed.is_empty() && !allowed.iter().any(|a| same(a, &mailbox))
        {
            return Err(Failure::Configuration);
        }
        quoted(&mailbox)?;
        let cursor = filters
            .cursor
            .filter(|s| !s.is_empty())
            .map(|s| {
                let encoded = s
                    .strip_prefix("c1_")
                    .ok_or(Failure::Configuration)?;
                let raw = URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| Failure::Configuration)?;
                let c: Cursor = serde_json::from_slice(&raw).map_err(|_| Failure::Configuration)?;
                if c.m != mailbox || c.v == 0 || c.b == 0 {
                    return Err(Failure::Configuration);
                }
                Ok(c)
            })
            .transpose()?;
        let mut criteria = Vec::new();
        if let Some(c) = &cursor {
            criteria.push(format!("UID 1:{}", c.b.saturating_sub(1)));
        }
        for (field, raw) in [
            ("TEXT", filters.text),
            ("SUBJECT", filters.subject),
            ("FROM", filters.from_address),
            ("TO", filters.to_address),
        ] {
            if !raw.is_empty() {
                criteria.push(format!("{field} {}", quoted(&raw)?));
            }
        }
        for (field, date) in [("SINCE", filters.since), ("BEFORE", filters.before)] {
            if let Some(date) = date {
                criteria.push(format!("{field} {}", date.format("%d-%b-%Y")))
            }
        }
        if let Some(unread) = filters.unread {
            criteria.push(if unread { "UNSEEN" } else { "SEEN" }.into())
        }
        if let Some(flagged) = filters.flagged {
            criteria.push(if flagged { "FLAGGED" } else { "UNFLAGGED" }.into())
        }
        match filters.has_attachments {
            Some(value) => {
                let predicate = "OR HEADER Content-Disposition \"attachment\" HEADER Content-Type \"multipart/mixed\"";
                criteria.push(if value {
                    predicate.to_owned()
                } else {
                    format!("NOT ({predicate})")
                });
            }
            None => {}
        }
        if criteria.is_empty() {
            criteria.push("ALL".into())
        }
        Ok(Self {
            mailbox,
            criteria,
            cursor,
            limit: filters.limit.unwrap_or(20).max(1) as usize,
        })
    }
    pub(super) fn command(&self, validity: u32) -> Result<Option<String>, Failure> {
        if let Some(cursor) = &self.cursor {
            if cursor.v != validity {
                return Err(Failure::Configuration);
            }
            if cursor.b == 1 {
                return Ok(None);
            }
        }
        Ok(Some(format!(
            "UID SEARCH CHARSET UTF-8 {}",
            self.criteria.join(" ")
        )))
    }
    pub(super) fn contains(&self, uid: u32) -> bool {
        uid > 0 && self.cursor.as_ref().is_none_or(|cursor| uid < cursor.b)
    }
    pub(super) fn next(&self, v: u32, b: u32) -> Result<String, Failure> {
        let data = serde_json::to_vec(&Cursor {
            m: self.mailbox.clone(),
            v,
            b,
        })
        .map_err(|_| Failure::Configuration)?;
        Ok(format!("c1_{}", URL_SAFE_NO_PAD.encode(data)))
    }
}

#[cfg(test)]
include!("../../tests/imap/search/query/cases.rs");
