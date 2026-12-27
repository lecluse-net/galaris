//! A Console URI must have appeared in the exact visible message. Personal
//! messages publish explicit attachments only, never private links in prose.
use super::{Membership, Tx, VISIBLE_MESSAGES};
use crate::app::{
    file_share::normalized_file_locator, messenger::native_input::visible_message_text,
};
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};
use uuid::Uuid;

pub(crate) async fn published(
    tx: &mut Tx<'_>,
    member: &Membership,
    message: Uuid,
    uri: &str,
) -> Result<bool, sqlx::Error> {
    if !uri.starts_with("console://") {
        return Ok(false);
    }
    let row: Option<(bool, String, bool)> = sqlx::query_as(&format!(
        "SELECT message.direction='outbound',message.text,
                COALESCE((CASE WHEN message.metadata ? 'rust_chat_file' THEN message.metadata->'chat_references'
                        ELSE message.metadata->'resource_uris' END) ? $5, false)
         FROM public.messenger_messages message
         WHERE {VISIBLE_MESSAGES} AND message.id=$4 FOR SHARE OF message"
    ))
    .bind(member.room_id)
    .bind(member.connection_id)
    .bind(member.service_id)
    .bind(message)
    .bind(uri)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.is_some_and(|(outbound, text, attached)| {
        attached || (outbound && in_preview(&visible_message_text(&text), uri))
    }))
}

fn in_preview(text: &str, requested: &str) -> bool {
    text_references(text, true).any(|uri| uri == requested)
}

fn text_references(text: &str, outbound: bool) -> impl Iterator<Item = String> + '_ {
    use pulldown_cmark::{Event, Parser, Tag};
    static REFERENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s<>"'`]+"#).unwrap());
    // Imported scripts and styles are dependencies, not shared web pages.
    let mut code = Parser::new(text).into_offset_iter().filter_map(|(event, range)| {
        matches!(event, Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock)).then_some(range)
    }).peekable();
    let mut seen = HashSet::new();
    REFERENCE
        .find_iter(text)
        .filter(move |m| {
            if !m.as_str().get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) {
                return true;
            }
            while code.next_if(|range| range.end <= m.start()).is_some() {}
            !code.peek().is_some_and(|range| range.contains(&m.start()))
        })
        .filter_map(|m| reference(m.as_str()))
        .filter(move |uri| {
            outbound
                || matches!(
                    uri.split_once("://").map(|pair| pair.0),
                    Some("file" | "document" | "memory" | "galaris" | "https")
                )
        })
        .filter(move |uri| seen.insert(uri.clone()))
}

/// The caller checks the selected room membership in the same snapshot.
pub(crate) async fn message_references(
    db: &mut Tx<'_>,
    room: Uuid,
    message: Uuid,
) -> Result<Option<(Vec<String>, bool)>, sqlx::Error> {
    let row = sqlx::query_as::<_, (bool,String,Option<serde_json::Value>,bool)>(&format!(
        "WITH scope AS (
           SELECT r.id AS room_id,c.id AS connection_id,c.service_id,s.code='chat' AS native
           FROM public.messenger_rooms r JOIN public.connections c ON c.id=r.connection_id
           JOIN public.services s ON s.id=c.service_id WHERE r.id=$1 AND r.deleted_at IS NULL
         )
         SELECT message.direction='outbound',message.text,
           CASE WHEN message.metadata ? 'rust_chat_file' THEN message.metadata->'chat_references' ELSE message.metadata->'resource_uris' END,
           scope.native AND message.metadata ? 'rust_native_image'
         FROM public.messenger_messages message CROSS JOIN scope
         WHERE {} AND message.id=$2 FOR SHARE OF message", super::CHAT_VISIBLE_MESSAGES
    )).bind(room).bind(message).fetch_optional(&mut **db).await?;
    Ok(row.map(|(outbound, text, attached, image)| {
        (preview_references(outbound, &text, attached), image)
    }))
}

pub(in crate::app::messenger) fn preview_references(
    outbound: bool,
    text: &str,
    attached: Option<serde_json::Value>,
) -> Vec<String> {
    let text = visible_message_text(text);
    let mut seen = HashSet::new();
    attached
        .as_ref()
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str().map(str::to_owned))
        .chain(text_references(&text, outbound))
        .filter(|uri| seen.insert(uri.clone()))
        .collect()
}

fn reference(raw: &str) -> Option<String> {
    let mut raw = raw.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    // Markdown emphasis may wrap the whole link, e.g. **[open](file://…)**.
    let unwrapped = raw.trim_end_matches(['*', '_', '~']);
    if raw.starts_with("file://") && unwrapped.ends_with(')') {
        raw = unwrapped;
    }
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        if raw.ends_with(close) {
            let extra = raw
                .matches(close)
                .count()
                .saturating_sub(raw.matches(open).count());
            let suffix = raw.len() - raw.trim_end_matches(close).len();
            raw = &raw[..raw.len() - suffix.min(extra)];
        }
    }
    let (scheme, locator) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    // Count distinct previews in display order, including other providers.
    match scheme.as_str() {
        "about" | "blob" | "cid" | "coap" | "coaps" | "data" | "dav" | "dns" | "ftp" | "ftps"
        | "git" | "http" | "imap" | "ipfs" | "ipns" | "javascript" | "ldap" | "ldaps"
        | "magnet" | "mailto" | "nfs" | "nntp" | "pop" | "rtmp" | "rtsp" | "sftp" | "smb"
        | "smtp" | "ssh" | "svn" | "tel" | "telnet" | "urn" | "ws" | "wss" | "workspace"
        | "processus" => return None,
        "https" => {
            let mut web = url::Url::parse(raw).ok()?;
            if !web.username().is_empty() || web.password().is_some() {
                return None;
            }
            web.set_fragment(None);
            return Some(web.into());
        }
        "file" | "memory" => {
            let id = Uuid::parse_str(locator).ok()?;
            if scheme == "file" && !id.to_string().eq_ignore_ascii_case(locator) {
                return None;
            }
            return Some(format!("{scheme}://{id}"));
        }
        _ => {}
    }
    let path = normalized_file_locator(locator)?;
    if scheme == "document" {
        match path.split('/').collect::<Vec<_>>().as_slice() {
            ["folders"] => (),
            ["folders", id] | [id] | [id, "attachments"] => {
                Uuid::parse_str(id).ok()?;
            }
            [id, "attachments", attachment] => {
                Uuid::parse_str(id).ok()?;
                Uuid::parse_str(attachment).ok()?;
            }
            _ => return None,
        }
    }
    let trailing = if locator.ends_with('/') { "/" } else { "" };
    Some(format!("{scheme}://{path}{trailing}"))
}

#[test]
fn repository_preview_skips_web_dependencies_but_keeps_shared_links() {
    let url = "https://cdn.example.invalid/library.js";
    let html = format!(r#"<html><script src="{url}"></script></html>"#);
    for text in [html.clone(), format!("```html\n{html}\n```"), format!("~~~html\n{html}\n~~~")] {
        assert!(preview_references(true, &text, None).is_empty());
        assert_eq!(preview_references(true, &format!("{text}\n\n[Link]({url})"), None), [url]);
        assert_eq!(preview_references(false, &text, Some(serde_json::json!([url]))), [url]);
    }
}

#[test]
fn repository_preview_matches_all_distinct_exact_references() {
    let uri = "console://team/alpha/";
    assert!(in_preview("See [repo](Console://team/%61lpha/).", uri));
    assert!(!in_preview("See console://team/alpha/sub/", uri));
    assert!(!in_preview(
        "https://example.invalid/console://team/alpha/",
        uri
    ));
    let before = (1..=8)
        .map(|id| format!("console://other/{id} "))
        .collect::<String>();
    assert!(in_preview(&format!("{before}{uri}"), uri));
    assert_eq!(
        preview_references(true, &format!("{before}{uri} {uri}"), None).len(),
        9
    );
    assert!(in_preview(
        &format!("{}{uri}", "console://other/ ".repeat(9)),
        uri
    ));
}
