//! Agent reads of exact external Messenger attachment URIs. The caller
//! rechecks the tool grant and the journal snapshot after remote I/O.
use crate::{
    app::{harness::contracts::InferenceError, messenger},
    core::http::AppState,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use tokio::io::AsyncReadExt;

pub(crate) fn handles(args: &Map<String, Value>) -> bool {
    let Some((scheme, locator)) = args
        .get("uri")
        .and_then(Value::as_str)
        .and_then(|uri| uri.split_once("://"))
    else {
        return false;
    };
    if locator.starts_with("account/") && locator.contains("/files/") {
        return true;
    }
    service_scheme(scheme) && locator
        .split_once('/')
        .is_some_and(|(room, id)| !room.is_empty() && uuid::Uuid::parse_str(id).is_ok())
}

/// Reserved namespaces are resolved by their native handlers, including
/// malformed requests that should return that handler's correction.
pub(super) fn service_scheme(scheme: &str) -> bool {
    !matches!(
        scheme,
        "galaris"
            | "document"
            | "data"
            | "memory"
            | "file"
            | "chat"
            | "mail"
            | "console"
            | "http"
            | "https"
            | "image"
            | "processus"
            | "workspace"
            | "messenger"
    )
}

pub(crate) struct Plan {
    agent: i32,
    uri: String,
    info: bool,
    offset: usize,
    count: usize,
    item: Source,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum Source {
    Archive(messenger::ArchivedAttachment),
    Connected(super::personal::Selection),
}

impl Plan {
    pub(crate) async fn prepare(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        tool: &str,
        args: &Map<String, Value>,
    ) -> Result<Self, InferenceError> {
        if !handles(args) {
            return Err(InferenceError::Forbidden);
        }
        let (uri, offset, count) = match tool {
            "file_read" => super::documentation_read::parse_arguments(args.clone())
                .map_err(|_| InferenceError::InvalidRequest("Invalid attachment page."))?,
            "file_info" => {
                let (uri, _) = super::documentation_navigation::parse_arguments(
                    super::documentation_navigation::Tool::Info,
                    args.clone(),
                )
                .map_err(|_| InferenceError::InvalidRequest("Invalid attachment descriptor."))?;
                (uri, 0, 0)
            }
            _ => return Err(InferenceError::Forbidden),
        };
        let item = if uri.contains("://account/") && uri.contains("/files/") {
            Source::Connected(
                super::personal::Selection::admit(tx, agent, &uri)
                    .await
                    .map_err(|_| InferenceError::Forbidden)?,
            )
        } else {
            Source::Archive(
                messenger::resolve_archive(tx, agent, None, &uri)
                    .await
                    .map_err(|_| InferenceError::Storage)?
                    .ok_or(InferenceError::Forbidden)?,
            )
        };
        Ok(Self {
            agent,
            info: tool == "file_info",
            uri,
            offset,
            count,
            item,
        })
    }
    pub(crate) fn tool(&self) -> &'static str {
        if self.info { "file_info" } else { "file_read" }
    }
    pub(crate) fn signature(&self) -> [u8; 32] {
        match &self.item {
            Source::Archive(item) => self.sign(&item.source()),
            Source::Connected(_) => self.sign(&self.item),
        }
    }

    pub(crate) fn recognizes(&self, stamp: [u8; 32]) -> bool {
        // Older sealed observations included mutable display metadata.
        self.signature() == stamp || self.sign(&self.item) == stamp
    }

    fn sign(&self, source: &impl serde::Serialize) -> [u8; 32] {
        Sha256::digest(
            serde_json::to_vec(&(
                self.agent,
                &self.uri,
                self.info,
                self.offset,
                self.count,
                source,
            ))
            .expect("serializable attachment metadata"),
        )
        .into()
    }
    pub(crate) async fn execute(&self, state: &AppState) -> Result<Value, InferenceError> {
        let item = match &self.item {
            Source::Connected(selection) => {
                return Box::pin(selection.read(
                    state,
                    self.agent,
                    self.info,
                    self.offset,
                    self.count,
                ))
                .await
                .map_err(|_| InferenceError::Forbidden);
            }
            Source::Archive(item) => item,
        };
        if self.info {
            return item
                .describe(state, self.agent, &self.uri)
                .await
                .map_err(|_| InferenceError::Storage)?
                .ok_or(InferenceError::Forbidden);
        }
        let text = is_text(&item.mime);
        let mut file = item
            .read(state, self.agent, &self.uri, u64::MAX)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .await
            .map_err(|_| InferenceError::Storage)?;
        page(&self.uri, &item.mime, &bytes, text, self.offset, self.count)
    }
}

pub(super) fn fold(value: &str) -> String {
    use caseless::Caseless;
    value.chars().default_case_fold().collect()
}

pub(super) fn excerpt(data: &[u8], needle: &str) -> Option<String> {
    let source = String::from_utf8_lossy(data);
    let folded = fold(&source);
    let byte = folded.find(needle)?;
    let position = folded[..byte].chars().count();
    let start = position.saturating_sub(80);
    Some(
        source
            .chars()
            .skip(start)
            .take(position + 240.max(needle.chars().count()) - start)
            .collect(),
    )
}

pub(super) fn is_text(mime: &str) -> bool {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json" | "application/xml" | "application/javascript"
        )
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
}

pub(super) fn page(
    uri: &str,
    mime: &str,
    bytes: &[u8],
    text: bool,
    offset: usize,
    count: usize,
) -> Result<Value, InferenceError> {
    if text && let Ok(content) = std::str::from_utf8(bytes) {
        let total = content.chars().count();
        let start = offset.min(total);
        let end = start.saturating_add(count).min(total);
        return Ok(
            json!({"uri":uri,"media_type":mime,"encoding":"utf-8","content":content.chars().skip(start).take(count).collect::<String>(),"start":start,"end":end,"total":total,"next_offset":(end<total).then_some(end)}),
        );
    }
    Ok(binary_page(uri, mime, bytes, 0, bytes.len()))
}

pub(super) fn binary_page(uri: &str, mime: &str, bytes: &[u8], offset: usize, count: usize) -> Value {
    let start = offset.min(bytes.len());
    let end = start.saturating_add(count).min(bytes.len());
    json!({
        "uri":uri, "media_type":mime, "encoding":"base64",
        "content":STANDARD.encode(&bytes[start..end]),
        "start":start, "end":end, "total":bytes.len(),
        "next_offset":(end < bytes.len()).then_some(end)
    })
}

#[cfg(test)]
#[test]
fn attachment_pages_preserve_character_offsets_and_whole_binary_files() {
    let source = "a🌍éZ".as_bytes();
    let read = |offset| page("fixture://room/item", "text/plain", source, true, offset, 2).unwrap();
    assert_eq!(read(1)["content"], "🌍é");
    assert_eq!(read(1)["next_offset"], 3);
    assert_eq!(read(3)["content"], "Z");
    assert_eq!(read(usize::MAX)["start"], 4);
    assert_eq!(
        page("fixture://room/item", "text/plain", &[255], true, 1, 1).unwrap()["content"],
        "/w=="
    );
    let bytes = vec![0; (1 << 20) + 1];
    let binary = page("fixture://room/item", "image/png", &bytes, false, 0, 1).unwrap();
    assert_eq!(
        STANDARD
            .decode(binary["content"].as_str().unwrap())
            .unwrap(),
        bytes
    );
}
