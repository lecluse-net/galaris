//! Header-only IMAP search. Never select a mailbox read-write or mark a result seen.
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod display;
pub(in crate::bridge::mail) use display::unread_counts;
mod archive;
pub(in crate::bridge::mail) use archive::save;
mod body;
mod change;
pub(in crate::bridge::mail) use change::Edit;
mod query;
pub(in crate::bridge::mail) use body::{Body, read, read_with};
pub(in crate::bridge::mail) use query::Query;

fn same(a: &str, b: &str) -> bool {
    a == b || a.eq_ignore_ascii_case("INBOX") && b.eq_ignore_ascii_case("INBOX")
}
pub(in crate::bridge::mail) async fn search(
    settings: Settings,
    q: Query,
) -> Result<Value, Failure> {
    page(settings, q, false).await
}

pub(in crate::bridge::mail) async fn page(settings: Settings, q: Query, previews: bool) -> Result<Value, Failure> {
    sync_page(settings, q, previews, None).await
}

pub(in crate::bridge::mail) async fn sync_page(
    settings: Settings, q: Query, previews: bool, previous: Option<Value>,
) -> Result<Value, Failure> {
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    session(settings,trust,move|wire,budget|{
        let validity=select(wire,budget,&q.mailbox)?;
        let mut ids=BTreeSet::new();
        if let Some(query)=q.command(validity)? {
            command(wire,budget,"A5",&query,|line,_|{
                let mut fields=line.split(u8::is_ascii_whitespace).filter(|s|!s.is_empty());
                if fields.next()==Some(b"*".as_slice()) && fields.next().is_some_and(|s|s.eq_ignore_ascii_case(b"SEARCH")){
                    for field in fields{
                        let uid=number(field)?;
                        if !q.contains(uid){return Err(Failure::Unavailable)}
                        ids.insert(uid);
                        if ids.len()>q.limit+1{ids.pop_first();}
                    }
                }
                Ok(())
            })?;
        }
        let truncated=ids.len()>q.limit;
        let ids = ids.into_iter().rev().take(q.limit).collect::<Vec<_>>();
        let next = if truncated { Some(q.next(validity, *ids.last().ok_or(Failure::Unavailable)?)?) } else { None };
        let messages = page_rows(wire, budget, &q.mailbox, validity, ids, previous, previews)?;
        Ok(json!({"mailbox":q.mailbox,"uid_validity":validity,"messages":messages,"next_cursor":next,"truncated":truncated}))
    }).await
}

// UIDs are immutable only inside one mailbox generation. SEARCH establishes
// membership (including expunges), FLAGS updates existing rows, and only
// newly visible UIDs need headers and previews. Servers may reply out of order.
fn page_rows(
    wire: &mut Wire, budget: &mut usize, mailbox: &str, validity: u32,
    ids: Vec<u32>, previous: Option<Value>, previews: bool,
) -> Result<Vec<Value>, Failure> {
    let mut known = BTreeMap::new();
    if let Some(mut page) = previous && let Value::Array(rows) = page["messages"].take() {
        for row in rows {
            if let Some(reference) = row["ref"].as_str()
                && let Ok(id) = identity(reference)
                && id.uid_validity == validity && id.mailbox == mailbox
            {
                known.insert(id.uid, row);
            }
        }
    }
    let (existing, missing): (Vec<_>, Vec<_>) = ids.iter().copied().partition(|uid| known.contains_key(uid));
    let mut results = BTreeMap::new();
    for (n, chunk) in existing.chunks(100).enumerate() {
        let cmd = format!("UID FETCH {} (UID FLAGS)", uid_set(chunk));
        command(wire, budget, &format!("U{n}"), &cmd, |line, _| {
            let upper = std::str::from_utf8(line).map_err(|_| Failure::Unavailable)?.to_ascii_uppercase();
            let Some((_, fields)) = upper.split_once(" FETCH (") else { return Ok(()) };
            if !fields.contains("UID ") { return Ok(()) }
            let (uid, flags) = uid_flags(fields.strip_suffix(')').ok_or(Failure::Unavailable)?)?;
            if chunk.contains(&uid) && let Some(mut row) = known.remove(&uid) {
                let has = |flag: &str| flags.split_ascii_whitespace().any(|f| f == flag);
                row["seen"] = json!(has("\\SEEN"));
                row["flagged"] = json!(has("\\FLAGGED"));
                row["labels"] = json!((1..=5).filter(|n| has(&format!("$LABEL{n}"))).collect::<Vec<_>>());
                results.insert(uid, row);
            }
            Ok(())
        })?;
    }
    let mut added = Vec::new();
    for (n, chunk) in missing.chunks(100).enumerate() {
        for (uid, (flags, bytes)) in fetch_many(wire, budget, &format!("F{n}"), chunk, None)? {
            added.push(summary(&bytes, mailbox, validity, uid, &flags)?);
        }
    }
    if previews && !added.is_empty() {
        // Optional enrichment cannot invalidate a successful header page.
        let _ = display::previews(wire, budget, &mut added);
    }
    for row in added {
        let uid = identity(row["ref"].as_str().ok_or(Failure::Unavailable)?)?.uid;
        results.insert(uid, row);
    }
    Ok(ids.into_iter().filter_map(|uid| results.remove(&uid)).collect())
}

fn uid_set(ids: &[u32]) -> String {
    ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

mod empty;
pub(in crate::bridge::mail) use empty::empty_special;

fn number(text: &[u8]) -> Result<u32, Failure> {
    std::str::from_utf8(text)
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n != 0)
        .ok_or(Failure::Unavailable)
}

fn select(wire: &mut Wire, budget: &mut usize, mailbox: &str) -> Result<u32, Failure> {
    let mut found = false;
    command(wire, budget, "A3", "LIST \"\" *", |line, literal| {
        if let Some(item) = folder(line, literal)
            && same(&item.name, mailbox)
            && item.selectable
        {
            found = true
        }
        Ok(())
    })?;
    if !found {
        return Err(Failure::Configuration);
    }
    open(wire, budget, mailbox, false)
}

fn open(wire: &mut Wire, budget: &mut usize, mailbox: &str, write: bool) -> Result<u32, Failure> {
    let mode = if write { "SELECT" } else { "EXAMINE" };
    let mut validity = None;
    command(
        wire,
        budget,
        "E1",
        &format!("{mode} {}", quoted(mailbox)?),
        |line, _| {
            if let Some(rest) = line
                .to_ascii_uppercase()
                .strip_prefix(b"* OK [UIDVALIDITY ")
            {
                let end = rest
                    .iter()
                    .position(|c| *c == b']')
                    .ok_or(Failure::Unavailable)?;
                if validity.replace(number(&rest[..end])?).is_some() {
                    return Err(Failure::Unavailable);
                }
            }
            Ok(())
        },
    )?;
    validity.ok_or(Failure::Unavailable)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    mailbox: String,
    uid_validity: u32,
    uid: u32,
}

pub(in crate::bridge::mail) fn mailbox(reference: &str) -> Result<String, Failure> {
    Ok(identity(reference)?.mailbox)
}

fn identity(reference: &str) -> Result<Identity, Failure> {
    let encoded = reference
        .strip_prefix("m1_")
        .filter(|s| s.len() <= 2045)
        .ok_or(Failure::Configuration)?;
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| Failure::Configuration)?;
    let id: Identity = serde_json::from_slice(&raw).map_err(|_| Failure::Configuration)?;
    if id.uid == 0 || id.uid_validity == 0 {
        return Err(Failure::Configuration);
    }
    Ok(id)
}

const HEADERS: &str = "HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID IN-REPLY-TO REFERENCES CONTENT-TYPE)";
fn fetch(
    wire: &mut Wire,
    budget: &mut usize,
    tag: &str,
    uid: u32,
    body_size: Option<usize>,
) -> Result<(String, Vec<u8>), Failure> {
    fetch_many(wire, budget, tag, &[uid], body_size)?.remove(&uid).ok_or(Failure::Unavailable)
}

fn uid_flags(fields: &str) -> Result<(u32, String), Failure> {
    let (before, after) = fields.split_once("FLAGS (").ok_or(Failure::Unavailable)?;
    let (flags, tail) = after.split_once(')').ok_or(Failure::Unavailable)?;
    let rest = format!("{before} {tail}");
    let mut parts = rest.split_ascii_whitespace();
    if parts.next() != Some("UID") { return Err(Failure::Unavailable) }
    let uid = number(parts.next().ok_or(Failure::Unavailable)?.as_bytes())?;
    if parts.next().is_some() { return Err(Failure::Unavailable) }
    Ok((uid, flags.to_owned()))
}

fn fetch_many(
    wire: &mut Wire, budget: &mut usize, tag: &str, ids: &[u32], body_size: Option<usize>,
) -> Result<BTreeMap<u32, (String, Vec<u8>)>, Failure> {
    let section = if body_size.is_some() { "" } else { HEADERS };
    write_command(
        wire,
        tag,
        &format!("UID FETCH {} (UID FLAGS BODY.PEEK[{section}])", uid_set(ids)),
    )?;
    let mut result = BTreeMap::new();
    loop {
        let line = read_line(wire, budget)?;
        if let Some(status) = tagged(&line, tag.as_bytes()) {
            if !status.eq_ignore_ascii_case(b"OK") {
                return Err(Failure::Unavailable);
            }
            return Ok(result);
        }
        if !line.starts_with(b"* ")
            || tagged(&line, b"*").is_some_and(|x| x.eq_ignore_ascii_case(b"BYE"))
        {
            return Err(Failure::Unavailable);
        }
        let Some((prefix, size)) = literal_size(&line) else {
            continue;
        };
        if result.len() >= ids.len()
            || size > *budget
            || body_size.map_or(size > 256 * 1024, |expected| size != expected)
        {
            return Err(Failure::Unavailable);
        }
        let metadata = std::str::from_utf8(prefix)
            .map_err(|_| Failure::Unavailable)?
            .to_ascii_uppercase();
        let (seq, attributes) = metadata
            .strip_prefix("* ")
            .and_then(|s| s.split_once(" FETCH ("))
            .ok_or(Failure::Unavailable)?;
        number(seq.as_bytes())?;
        let attributes = attributes
            .strip_suffix(&format!("BODY[{section}]"))
            .ok_or(Failure::Unavailable)?;
        let mut bytes = vec![0; size];
        *budget -= size;
        wire.read_exact(&mut bytes)?;
        let tail = read_line(wire, budget)?;
        let end = std::str::from_utf8(&tail)
            .ok()
            .and_then(|s| s.strip_suffix(')'))
            .ok_or(Failure::Unavailable)?;
        let fields = format!("{attributes} {}", end.to_ascii_uppercase());
        let (uid, flags) = uid_flags(&fields)?;
        if !ids.contains(&uid) || result.insert(uid, (flags, bytes)).is_some() {
            return Err(Failure::Unavailable);
        }
    }
}

#[derive(Serialize)]
struct Reference<'a> {
    mailbox: &'a str,
    uid_validity: u32,
    uid: u32,
}

fn summary(
    raw: &[u8],
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
    flags: &str,
) -> Result<Value, Failure> {
    let message = mail_parser::MessageParser::default()
        .parse_headers(raw)
        .ok_or(Failure::Unavailable)?;
    let payload = serde_json::to_vec(&Reference {
        mailbox,
        uid_validity,
        uid,
    })
    .map_err(|_| Failure::Unavailable)?;
    let sender = message
        .from()
        .and_then(|v| v.iter().find(|a| a.address().is_some()));
    let clean = |value: &str, limit| {
        value
            .chars()
            .take(limit)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .trim()
            .to_owned()
    };
    let recipients = message
        .to()
        .into_iter()
        .flat_map(|x| x.iter())
        .filter_map(|x| x.address())
        .take(100)
        .map(|s| clean(s, 320))
        .collect::<Vec<_>>();
    let has_flag = |name: &str| {
        flags
            .split_ascii_whitespace()
            .any(|f| f.eq_ignore_ascii_case(name))
    };
    Ok(json!({
        "ref":format!("m1_{}",URL_SAFE_NO_PAD.encode(payload)),
        "subject":clean(message.subject().unwrap_or_default(),2000),
        "from_name":clean(sender.and_then(|s|s.name()).unwrap_or_default(),2000),
        "from_address":clean(sender.and_then(|s|s.address()).unwrap_or_default(),320),
        "to_addresses":recipients,
        "in_reply_to":message.header_raw("In-Reply-To").map(|s|clean(s,2000)),
        "references":message.header_raw("References").unwrap_or_default().split_whitespace().take(100).map(|s|clean(s,512)).collect::<Vec<_>>(),
        "labels":(1..=5).filter(|n|has_flag(&format!("$Label{n}"))).collect::<Vec<_>>(),
        "message_id":message.header_raw("Message-ID").map(|s|clean(s,2000)).filter(|s|!s.is_empty()),
        "date":message.date().filter(|d|d.is_valid()).map(|d|d.to_rfc3339()),
        "seen":has_flag("\\Seen"), "flagged":has_flag("\\Flagged"),
        "has_attachments":message.header_raw("Content-Type").is_some_and(|s|s.to_ascii_lowercase().contains("multipart/mixed"))
    }))
}

/// Resolve one live header without reading the MIME or creating a receipt.
pub(in crate::bridge::mail) async fn header(
    settings: Settings,
    mailbox: String,
    reference: &str,
) -> Result<Value, Failure> {
    let identity = identity(reference)?;
    if identity.mailbox != mailbox {
        return Err(Failure::Configuration);
    }
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    session(settings, trust, move |wire, budget| {
        let validity = select(wire, budget, &mailbox)?;
        if validity != identity.uid_validity {
            return Err(Failure::Configuration);
        }
        let (flags, bytes) = fetch(wire, budget, "F0", identity.uid, None)?;
        summary(&bytes, &mailbox, validity, identity.uid, &flags)
    }).await
}

/// RENAME preserves IMAP message UIDs and validity. Keep the same canonical reference format.
pub(in crate::bridge::mail) fn relocated(reference: &str, mailbox: &str) -> Result<String, Failure> {
    let identity = identity(reference)?;
    let payload = serde_json::to_vec(&Reference {
        mailbox,
        uid_validity: identity.uid_validity,
        uid: identity.uid,
    }).map_err(|_| Failure::Configuration)?;
    Ok(format!("m1_{}", URL_SAFE_NO_PAD.encode(payload)))
}
