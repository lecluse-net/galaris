//! Read-only file_info and file_list for the implemented Galaris namespace.

use serde::Deserialize;
use serde_json::{Map, Number, Value, json};
use sqlx::{Postgres, Transaction};

use crate::app::{
    documentation::{self, Corpus, PageInfo, SourceError},
    harness::contracts::InferenceError,
    services::native_capabilities::documentation_file_navigation_access,
};

use super::{
    documentation_read::natural_saturated,
    documentation_uri::{self, DOCUMENTATION_ROOT, Location, ROOT},
};

pub(crate) use crate::app::services::native_capabilities::DocumentationFileNavigation as Tool;

const DEFAULT_PAGE: usize = 100;
const MAX_PAGE: usize = 500;
const MAX_CURSOR_BYTES: usize = 16 * 1024;
const COLLECTION_CAPABILITIES: [&str; 2] = ["info", "list"];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidArguments,
    CollectionRequired,
    Denied,
    NotFound,
    InvalidCursor,
    Operation,
}

/// One call authorized by File Share and scoped to the current Catalogue
/// policy. Consume this witness in the same transaction that acquired it.
pub(crate) struct Permit {
    tool: Tool,
    catalogue: bool,
}

pub(crate) async fn authorize(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    tool: Tool,
) -> Result<Permit, InferenceError> {
    let catalogue = documentation_file_navigation_access(db, agent_id, tool).await?;
    Ok(Permit { tool, catalogue })
}

pub(crate) fn schema(tool: Tool) -> Value {
    match tool {
        Tool::Info => json!({
            "type": "object", "required": ["uri"], "additionalProperties": false,
            "properties": {
                "uri": {"type": "string"},
                "include_checksum": {"type": "boolean", "default": false}
            }
        }),
        Tool::List => json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "uri": {"type": "string", "default": ""},
                "recursive": {"type": "boolean", "default": false},
                "max_entries": {"type": "integer", "default": DEFAULT_PAGE},
                "cursor": {"type": "string", "default": ""}
            }
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InfoArgs {
    uri: String,
    #[serde(default, rename = "include_checksum")]
    _include_checksum: bool, // A shipped page always reports its checksum.
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    #[serde(default)]
    uri: String,
    #[serde(default, rename = "recursive")]
    _recursive: bool, // Documentation collections list their sources recursively.
    #[serde(default = "default_page")]
    max_entries: Number,
    #[serde(default)]
    cursor: String,
}

fn default_page() -> Number {
    Number::from(DEFAULT_PAGE)
}

pub(super) enum Operation {
    Info,
    List { limit: usize, cursor: String },
}

/// Fully checked request. Loading the corpus is only useful for a direct
/// Documentation request, after both current permissions have been verified.
pub(crate) struct Request {
    operation: Operation,
    location: Option<Location>,
    catalogue: bool,
}

pub(super) fn parse_arguments(
    tool: Tool,
    arguments: Map<String, Value>,
) -> Result<(String, Operation), Error> {
    let value = Value::Object(arguments);
    let (uri, operation) = match tool {
        Tool::Info => {
            let args: InfoArgs =
                serde_json::from_value(value).map_err(|_| Error::InvalidArguments)?;
            (args.uri, Operation::Info)
        }
        Tool::List => {
            let args: ListArgs =
                serde_json::from_value(value).map_err(|_| Error::InvalidArguments)?;
            if args.cursor.len() > MAX_CURSOR_BYTES {
                return Err(Error::InvalidCursor);
            }
            let limit = natural_saturated(&args.max_entries)
                .map_err(|_| Error::InvalidArguments)?
                .clamp(1, MAX_PAGE);
            (
                args.uri,
                Operation::List {
                    limit,
                    cursor: args.cursor,
                },
            )
        }
    };

    Ok((uri, operation))
}

impl Permit {
    pub(crate) fn prepare(self, arguments: Map<String, Value>) -> Result<Request, Error> {
        let (uri, operation) = parse_arguments(self.tool, arguments)?;
        let location = documentation_uri::parse(&uri).map_err(|()| Error::InvalidArguments)?;
        if let Some(location) = &location {
            if !self.catalogue {
                return Err(Error::Denied);
            }
            if !location.collection && matches!(operation, Operation::List { .. }) {
                return Err(Error::CollectionRequired);
            }
        }
        Ok(Request {
            operation,
            location,
            catalogue: self.catalogue,
        })
    }
}

impl Request {
    pub(crate) fn needs_corpus(&self) -> bool {
        self.location.is_some()
    }

    pub(crate) fn execute(self, corpus: Option<&Corpus>, include_agent_resources: bool) -> Result<String, Error> {
        let output = match (self.operation, self.location) {
            (Operation::Info, None) => root_descriptor(),
            (Operation::List { cursor, limit }, None) => {
                let position = root_offset(&cursor)?;
                let mut entries = vec![super::agent_directory::collection()];
                if self.catalogue {
                    entries.push(documentation_collection(
                        DOCUMENTATION_ROOT,
                        "documentation",
                        None,
                    ));
                }
                entries.push(super::goal_directory::collection());
                if include_agent_resources {
                    entries.extend(super::resource_directory::collections());
                    entries.push(super::process_directory::collection());
                    entries.push(super::skill_directory::collection());
                }
                let more = entries.len().saturating_sub(position) > limit;
                listing(
                    ROOT,
                    entries.into_iter().skip(position).take(limit).collect(),
                    more,
                    more.then(|| (position + limit).to_string()),
                )
            }
            (Operation::Info, Some(location)) => {
                describe_documentation(corpus.ok_or(Error::Operation)?, location)?
            }
            (Operation::List { limit, cursor }, Some(location)) => {
                let page = documentation::page_list(
                    corpus.ok_or(Error::Operation)?,
                    &location.path,
                    limit,
                    (!cursor.is_empty()).then_some(cursor.as_str()),
                )
                .map_err(map_source_error)?;
                listing(
                    &location.collection_uri(),
                    page.entries.into_iter().map(page_descriptor).collect(),
                    page.truncated,
                    page.next_cursor,
                )
            }
        };
        serde_json::to_string_pretty(&output).map_err(|_| Error::Operation)
    }
}

fn describe_documentation(corpus: &Corpus, location: Location) -> Result<Value, Error> {
    if !location.collection {
        return documentation::page_info(corpus, &location.path)
            .map(page_descriptor)
            .map_err(map_source_error);
    }
    if !location.path.is_empty() {
        let prefix = format!("{}/", location.path);
        if !corpus
            .pages
            .iter()
            .any(|page| page.path.starts_with(&prefix))
        {
            return Err(Error::NotFound);
        }
    }
    Ok(documentation_collection(
        &location.collection_uri(),
        location.entry_name(),
        Some(corpus),
    ))
}

pub(super) fn root_offset(cursor: &str) -> Result<usize, Error> {
    if cursor.is_empty() {
        return Ok(0);
    }
    if !cursor.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::InvalidCursor);
    }
    Ok(cursor.parse().unwrap_or(usize::MAX))
}

fn map_source_error(error: SourceError) -> Error {
    match error {
        SourceError::Missing => Error::NotFound,
        SourceError::Invalid(_) => Error::InvalidCursor,
        SourceError::Io(_) => Error::Operation,
    }
}

fn documentation_collection(uri: &str, entry: &str, corpus: Option<&Corpus>) -> Value {
    let metadata = corpus.map_or_else(
        || json!({}),
        |corpus| {
            json!({
                "corpus_revision": corpus.revision, "build_version": corpus.build_version,
                "search_function": "documentation_search"
            })
        },
    );
    collection_descriptor(
        uri,
        "Galaris documentation",
        "collection_documentation",
        entry,
        "inode/directory",
        metadata,
    )
}

pub(super) fn collection_descriptor(
    uri: &str,
    name: &str,
    label: &str,
    entry: &str,
    media: &str,
    metadata: Value,
) -> Value {
    json!({
        "indexing_status": "excluded", "uri": uri, "name": name, "label_code": label,
        "entry_name": entry, "is_collection": true, "media_type": media,
        "capabilities": COLLECTION_CAPABILITIES, "metadata": metadata
    })
}

fn page_descriptor(page: PageInfo<'_>) -> Value {
    json!({
        "indexing_status": "excluded", "uri": page.uri, "name": page.name,
        "entry_name": page.name, "is_collection": false, "media_type": page.media_type,
        "size": page.size, "checksum": page.checksum, "capabilities": ["info", "read"],
        "metadata": page.metadata
    })
}

pub(super) fn listing(
    uri: &str,
    entries: Vec<Value>,
    truncated: bool,
    next_cursor: Option<String>,
) -> Value {
    let mut list = json!({
        "indexing_status": "excluded", "uri": uri, "entries": entries, "ancestors": [],
        "truncated": truncated
    });
    if let Some(cursor) = next_cursor {
        list["next_cursor"] = Value::String(cursor);
    }
    list
}

pub(super) fn root_descriptor() -> Value {
    collection_descriptor(
        ROOT,
        "Galaris",
        "scheme_galaris",
        "galaris",
        "application/vnd.galaris.collection+json",
        json!({}),
    )
}

pub(super) fn encode_resource(mut row: Value) -> Result<String, InferenceError> {
    fn omit_nulls(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.retain(|_, v| !v.is_null());
                object.values_mut().for_each(omit_nulls);
            }
            Value::Array(values) => values.iter_mut().for_each(omit_nulls),
            _ => {}
        }
    }
    omit_nulls(&mut row);
    serde_json::to_string_pretty(&row).map_err(|_| InferenceError::Storage)
}

pub(super) fn json_page(uri: &str, media: &str, source: &str, offset: usize, limit: usize) -> Value {
    let total = source.chars().count();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let content: String = source.chars().skip(start).take(end - start).collect();
    let mut page = json!({"uri":uri,"indexing_status":"excluded","media_type":media,"encoding":"utf-8",
        "content":content,"start":start,"end":end,"total":total});
    if end < total {
        page["next_offset"] = json!(end);
    }
    page
}
