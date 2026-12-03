//! Browser wire contract for the native Document provider.

use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, PartialEq, Eq)]
pub enum DocumentLocation {
    Root,
    Folders,
    Folder(String),
    Leaf(String),
    Attachments(String),
    Attachment { document: String, file: String },
}

impl DocumentLocation {
    pub fn parse(raw: &str) -> Option<Self> {
        let (scheme, tail) = raw.trim().split_once("://")?;
        if !scheme.eq_ignore_ascii_case("document") || tail.contains(['?', '#', '\\', '%']) {
            return None;
        }
        let path: Vec<_> = tail
            .trim_matches('/')
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        Some(match path.as_slice() {
            [] => Self::Root,
            ["folders"] => Self::Folders,
            ["folders", id] => Self::Folder(uuid(id)?),
            [id] => Self::Leaf(uuid(id)?),
            [id, "attachments"] => Self::Attachments(uuid(id)?),
            [id, "attachments", file] => Self::Attachment {
                document: uuid(id)?,
                file: uuid(file)?,
            },
            _ => return None,
        })
    }
}

fn uuid(raw: &str) -> Option<String> {
    let value = raw
        .strip_prefix("urn:uuid:")
        .or_else(|| raw.strip_prefix('{')?.strip_suffix('}'))
        .unwrap_or(raw);
    if !matches!(value.len(), 32 | 36) {
        return None;
    }
    let mut id = String::with_capacity(36);
    for (index, byte) in value.bytes().enumerate() {
        if value.len() == 36 && matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
            continue;
        }
        if !byte.is_ascii_hexdigit() {
            return None;
        }
        if matches!(id.len(), 8 | 13 | 18 | 23) {
            id.push('-');
        }
        id.push(char::from(byte.to_ascii_lowercase()));
    }
    Some(id)
}

#[derive(Serialize)]
pub struct Entry {
    pub uri: String,
    pub name: String,
    pub entry_name: String,
    pub label_code: Option<&'static str>,
    pub is_collection: bool,
    pub media_type: String,
    pub size: Option<i64>,
    pub modified_at: Option<String>,
    pub revision: Option<i32>,
    pub checksum: Option<String>,
    pub capabilities: Vec<&'static str>,
    pub metadata: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment_collection_uri: Option<String>,
    indexing_status: &'static str,
    pub lock_version: Option<i32>,
    etag: Option<String>,
}

impl Entry {
    pub fn new(uri: String, name: String, media_type: String, is_collection: bool) -> Self {
        let entry_name = uri
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|part| !part.contains(':'))
            .unwrap_or("document")
            .to_owned();
        Self {
            uri,
            name,
            entry_name,
            media_type,
            is_collection,
            size: None,
            modified_at: None,
            revision: None,
            checksum: None,
            label_code: None,
            capabilities: Vec::new(),
            metadata: json!({}),
            attachment_collection_uri: None,
            indexing_status: "excluded",
            lock_version: None,
            etag: None,
        }
    }
}

#[derive(Serialize)]
pub struct Listing {
    pub uri: String,
    pub entries: Vec<Entry>,
    pub ancestors: Vec<Entry>,
    pub truncated: bool,
    pub next_cursor: Option<String>,
    indexing_status: &'static str,
}

impl Listing {
    pub fn new(
        uri: String,
        entries: Vec<Entry>,
        ancestors: Vec<Entry>,
        offset: i64,
        more: bool,
    ) -> Self {
        let next_cursor = more.then(|| (offset + entries.len() as i64).to_string());
        Self {
            uri,
            entries,
            ancestors,
            truncated: more,
            next_cursor,
            indexing_status: "excluded",
        }
    }
}

pub fn document_scheme() -> Value {
    json!({"scheme":"document", "label":"Galaris document", "label_code":"scheme_document",
        "example":"document://<uuid>", "capabilities":["create","delete","list","rename","append","copy","edit","info","read","search","write"],
        "native":true, "root_listable":true, "recommended_listing_limit":null, "file_indexing_mode":"excluded"})
}
