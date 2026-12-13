//! File Share's read-only MCP projection of the shipped documentation corpus.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value, json};
use sqlx::{Postgres, Transaction};

use crate::app::{
    documentation::{self, Corpus, SourceError},
    harness::contracts::InferenceError,
    services::native_capabilities::documentation_file_read_access,
};

const DEFAULT_MAX_CHARS: usize = 20_000;
// This is the File Share limit for generic galaris:// resources. The
// Documentation facade can also be used outside File Share with another budget.
const MAX_FILE_READ_CHARS: usize = 50_000;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    InvalidArguments,
    Collection,
    NotFound,
    Operation,
}

/// One read under a Services grant. The caller must consume it before ending
/// the transaction that locked both policies, and may not cache it.
pub(crate) struct Permit(());

pub(crate) async fn authorize(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Permit, InferenceError> {
    documentation_file_read_access(db, agent_id).await?;
    Ok(Permit(()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    uri: String,
    #[serde(default = "zero")]
    offset: Number,
    #[serde(default = "default_max_chars")]
    max_chars: Number,
    revision: Option<i64>,
    selector: Option<String>,
}

fn zero() -> Number {
    Number::from(0)
}

fn default_max_chars() -> Number {
    Number::from(DEFAULT_MAX_CHARS)
}

pub(crate) struct Request {
    path: String,
    offset: usize,
    max_chars: usize,
}

pub(crate) fn schema() -> Value {
    json!({
        "type": "object", "required": ["uri"], "additionalProperties": false,
        "properties": {
            "uri": {"type": "string", "description": "Exact URI returned by documentation_search or file_list. Use galaris:// for discovery."},
            "offset": {"type": "integer", "default": 0},
            "max_chars": {"type": "integer", "default": DEFAULT_MAX_CHARS},
            "revision": {"anyOf": [{"type": "integer", "minimum": 1}, {"type": "null"}], "default": null},
            "selector": {"description":"Native process runs support /nodes/<page> starting at 1 and /events/<cursor> starting at 0.", "anyOf": [{"type": "string", "minLength": 1, "maxLength": 1024}, {"type": "null"}], "default": null}
        }
    })
}

pub(crate) fn parse(arguments: Map<String, Value>) -> Result<Request, ReadError> {
    let (uri, offset, max_chars) = parse_arguments(arguments)?;
    Ok(Request {
        path: source_path(&uri)?,
        offset,
        max_chars,
    })
}

pub(super) fn parse_arguments(
    arguments: Map<String, Value>,
) -> Result<(String, usize, usize), ReadError> {
    let args: Arguments = serde_json::from_value(Value::Object(arguments))
        .map_err(|_| ReadError::InvalidArguments)?;
    if args.revision.is_some() || args.selector.is_some() {
        return Err(ReadError::InvalidArguments);
    }
    Ok((
        args.uri,
        natural_saturated(&args.offset)?,
        natural_saturated(&args.max_chars)?.clamp(1, MAX_FILE_READ_CHARS),
    ))
}

pub(super) fn natural_saturated(number: &Number) -> Result<usize, ReadError> {
    // Keep Python's clamping behavior even for JSON integers larger than a
    // native integer. Negative offsets and character budgets clamp to zero.
    let value = number.to_string();
    let digits = value.strip_prefix('-').unwrap_or(&value);
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ReadError::InvalidArguments);
    }
    if value.starts_with('-') {
        Ok(0)
    } else {
        Ok(digits.parse().unwrap_or(usize::MAX))
    }
}

fn source_path(uri: &str) -> Result<String, ReadError> {
    let source = super::documentation_uri::parse(uri)
        .map_err(|()| ReadError::InvalidArguments)?
        .ok_or(ReadError::InvalidArguments)?;
    if source.path.is_empty() || source.collection {
        return Err(ReadError::Collection);
    }
    Ok(source.path)
}

#[derive(Serialize)]
struct FileRead<'a> {
    indexing_status: &'static str,
    uri: String,
    content: &'a str,
    encoding: &'static str,
    media_type: &'static str,
    start: usize,
    end: usize,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_offset: Option<usize>,
    corpus_revision: &'a str,
    checksum: &'a str,
    build_version: &'a str,
    offset_unit: &'static str,
}

impl Permit {
    pub(crate) fn read(self, corpus: &Corpus, request: Request) -> Result<String, ReadError> {
        let page =
            documentation::read_page(corpus, &request.path, request.offset, request.max_chars)
                .map_err(|error| match error {
                    SourceError::Missing => ReadError::NotFound,
                    SourceError::Invalid(_) | SourceError::Io(_) => ReadError::Operation,
                })?;
        serde_json::to_string_pretty(&FileRead {
            indexing_status: "excluded",
            uri: page.uri,
            content: page.content,
            encoding: "utf-8",
            media_type: page.media_type,
            start: page.start,
            end: page.end,
            total: page.total,
            next_offset: page.next_offset,
            corpus_revision: page.corpus_revision,
            checksum: page.checksum,
            build_version: page.build_version,
            offset_unit: page.offset_unit,
        })
        .map_err(|_| ReadError::Operation)
    }
}

#[cfg(test)]
mod tests;
