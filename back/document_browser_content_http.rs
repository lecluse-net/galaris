//! File Share transport over the native Document and immutable Storage owners.

use std::{io::SeekFrom, time::Duration};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::Response,
};
use galaris_agent::authorization::managed_for_read;
use galaris_database::query;
use galaris_document::{
    attachments::{self, Attachment, Read, Reader},
    browser_info::{self, DocumentInfo, Info},
};
use galaris_file_share::browser_listing::DocumentLocation;
use galaris_http::{ApplicationReads, query_fields};
use galaris_plugin::{
    admin::CatalogueRevocations,
    document_projection::HostPolicy,
    preview_projection::{self, Preview},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::super::document_attachment_http::source_code;
use super::{document_file_browser_http as browser, quoted, range};

const MAX_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_HTML_BLOCK_CHARS: usize = 50_000;

struct Request {
    agent: i32,
    location: Option<DocumentLocation>,
    management: bool,
    preview: bool,
}

impl Request {
    fn parse(uri: &Uri) -> Result<Self, Response> {
        let fields = query_fields(uri.query());
        let mut issues = Vec::new();
        let agent =
            browser::agent_id(fields.get("agent_id").map(String::as_str)).unwrap_or_else(|issue| {
                issues.push(issue);
                0
            });
        let reference = match fields.get("uri").map(String::as_str) {
            Some(raw) if raw.chars().count() > 4096 => {
                issues.push(browser::issue(
                    "uri",
                    "string_too_long",
                    "String should have at most 4096 characters",
                ));
                ""
            }
            Some(raw) => raw,
            None => {
                issues.push(browser::issue("uri", "missing", "Field required"));
                ""
            }
        };
        let mut flag = |name: &str, default: bool| {
            browser::boolean_flag(fields.get(name).map(String::as_str), name, default)
                .unwrap_or_else(|issue| {
                    issues.push(issue);
                    default
                })
        };
        let preview = flag("preview", true);
        let management = flag("management", false);
        if !issues.is_empty() {
            return Err(browser::validation(issues));
        }
        Ok(Self {
            agent,
            location: DocumentLocation::parse(reference),
            management,
            preview,
        })
    }
}

struct Selection {
    document: DocumentInfo,
    attachment: Option<Attachment>,
    inline: Option<String>,
    converter: Option<Preview>,
}

impl Selection {
    fn name(&self) -> &str {
        self.attachment
            .as_ref()
            .map_or(&self.document.title, |file| &file.metadata.name)
    }

    fn media_type(&self) -> &str {
        self.attachment
            .as_ref()
            .map_or(&self.document.media_type, |file| &file.metadata.media_type)
    }

    fn converter_key(&self) -> Option<(&str, &str)> {
        self.converter
            .as_ref()
            .map(|converter| (converter.code.as_str(), converter.digest.as_str()))
    }

    fn remains_current(&self, current: &Self) -> bool {
        self.document == current.document
            && self.attachment == current.attachment
            && self.converter_key() == current.converter_key()
    }
}

async fn select(
    api: &ApplicationReads,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    headers: &HeaderMap,
    request: &Request,
    include_bytes: bool,
) -> Result<Selection, Response> {
    let mut snapshot = api
        .pool()
        .begin()
        .await
        .map_err(|_| provider_unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await
        .map_err(|_| provider_unavailable())?;
    let caller = api
        .authorize_context_on(&mut snapshot, headers, browser::BROWSER)
        .await?;
    let forbidden = |result: Result<Response, galaris_database::Error>| {
        result.unwrap_or_else(|_| provider_unavailable())
    };
    let Some(location) = request.location.as_ref() else {
        return Err(forbidden(browser::denied(&mut snapshot, &caller).await));
    };
    let directory = matches!(
        location,
        DocumentLocation::Root | DocumentLocation::Folders | DocumentLocation::Folder(_)
    );
    if !browser::allowed(&caller, browser::DOCUMENT)
        && !(directory && browser::allowed(&caller, browser::DATA))
    {
        return Err(forbidden(browser::denied(&mut snapshot, &caller).await));
    }
    if !managed_for_read(
        &mut snapshot,
        request.agent,
        caller.identity.user_id,
        &caller.codes,
    )
    .await
    .map_err(|_| provider_unavailable())?
    {
        return Err(browser::detail(StatusCode::NOT_FOUND, "Agent not found"));
    }
    let (parent, asset) = match location {
        DocumentLocation::Root => return Err(browser::invalid()),
        DocumentLocation::Folders => return Err(provider_unavailable()),
        DocumentLocation::Folder(id) => {
            let human = request.management.then_some(caller.identity.user_id);
            return Err(
                match browser_info::folder(&mut snapshot, human, request.agent, id)
                    .await
                    .map_err(|_| provider_unavailable())?
                {
                    Info::Found(_) => provider_unavailable(),
                    failure => browser::info_failure(failure),
                },
            );
        }
        DocumentLocation::Leaf(id) => (id, None),
        DocumentLocation::Attachment { document, file } => (document, Some(file)),
        DocumentLocation::Attachments(id) => {
            return Err(
                match browser_info::document(&mut snapshot, request.agent, id)
                    .await
                    .map_err(|_| provider_unavailable())?
                {
                    Info::Found(_) => provider_unavailable(),
                    failure => browser::info_failure(failure),
                },
            );
        }
    };
    let body_limit = (include_bytes && asset.is_none()).then_some(MAX_SOURCE_BYTES as i64);
    let (document, inline) =
        match browser_info::inline_snapshot(&mut snapshot, request.agent, parent, body_limit)
            .await
            .map_err(|_| provider_unavailable())?
        {
            Info::Found(value) => value,
            failure => return Err(browser::info_failure(failure)),
        };
    let attachment = if let Some(asset) = asset {
        match attachments::resolve(
            &mut snapshot,
            Reader::ManagedAgent(request.agent),
            parent,
            asset,
        )
        .await
        .map_err(|_| provider_unavailable())?
        {
            Read::Found(value) => Some(value),
            Read::DocumentNotFound | Read::Forbidden | Read::AttachmentNotFound => {
                return Err(browser::unavailable());
            }
        }
    } else {
        None
    };
    let mut selection = Selection {
        document,
        attachment,
        inline,
        converter: None,
    };
    if request.preview {
        selection.converter = preview_projection::read(
            &mut snapshot,
            policy,
            revocations,
            None,
            Some(selection.name()),
        )
        .await
        .map_err(|_| provider_unavailable())?
        .into_iter()
        .next();
    }
    snapshot
        .commit()
        .await
        .map_err(|_| provider_unavailable())?;
    Ok(selection)
}

enum Opened {
    Document(Bytes),
    Attachment { file: tokio::fs::File, size: u64 },
}

impl Opened {
    fn size(&self) -> u64 {
        match self {
            Self::Document(value) => value.len() as u64,
            Self::Attachment { size, .. } => *size,
        }
    }

    async fn part(self, start: u64, length: u64) -> Result<Body, Response> {
        match self {
            Self::Document(value) => Ok(Body::from(
                value.slice(start as usize..(start + length) as usize),
            )),
            Self::Attachment { mut file, .. } => {
                file.seek(SeekFrom::Start(start))
                    .await
                    .map_err(|_| provider_unavailable())?;
                Ok(Body::from_stream(ReaderStream::new(file.take(length))))
            }
        }
    }
}

struct Prepared {
    opened: Opened,
    name: String,
    media: String,
}

async fn prepare(selection: &mut Selection) -> Result<Prepared, Response> {
    let converter = selection.converter.clone();
    let mut name = selection.name().to_owned();
    let mut media = selection.media_type().to_owned();
    let bytes = if let Some(attachment) = &selection.attachment {
        let file = attachment.file.clone();
        let size = file.size;
        if size > MAX_SOURCE_BYTES || attachment.metadata.size_bytes > MAX_SOURCE_BYTES {
            return Err(browser::invalid());
        }
        if let Some(converter) = &converter {
            if size > converter.max_input_bytes as u64 {
                return Err(browser::invalid());
            }
            let maximum = converter.max_input_bytes;
            Bytes::from(
                tokio::task::spawn_blocking(move || file.read_bounded(maximum))
                    .await
                    .map_err(|_| provider_unavailable())?
                    .map_err(file_error)?,
            )
        } else {
            let file = tokio::task::spawn_blocking(move || file.open_verified(MAX_SOURCE_BYTES))
                .await
                .map_err(|_| provider_unavailable())?
                .map_err(file_error)?;
            return Ok(Prepared {
                opened: Opened::Attachment {
                    file: tokio::fs::File::from_std(file),
                    size,
                },
                name,
                media,
            });
        }
    } else {
        let content = selection.inline.take().ok_or_else(browser::invalid)?;
        if selection.document.size > MAX_SOURCE_BYTES as i64 {
            return Err(browser::invalid());
        }
        let content = if media == "text/html" {
            tokio::task::spawn_blocking(move || {
                galaris_editorial::materialize_file_html(&content, MAX_HTML_BLOCK_CHARS)
            })
            .await
            .map_err(|_| provider_unavailable())?
            .map_err(|_| browser::invalid())?
        } else {
            content
        };
        if content.len() as u64 > MAX_SOURCE_BYTES {
            return Err(browser::invalid());
        }
        Bytes::from(content)
    };
    let bytes = if let Some(converter) = converter {
        if bytes.len() > converter.max_input_bytes {
            return Err(browser::invalid());
        }
        let converted = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || converter.convert(&bytes)),
        )
        .await
        .map_err(|_| browser::invalid())?
        .map_err(|_| provider_unavailable())?
        .map_err(|_| browser::invalid())?;
        name = "preview.txt".into();
        media = "text/plain".into();
        Bytes::from(converted)
    } else {
        bytes
    };
    Ok(Prepared {
        opened: Opened::Document(bytes),
        name,
        media,
    })
}

pub(super) async fn content(
    api: &ApplicationReads,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    headers: &HeaderMap,
    uri: Uri,
) -> Response {
    let serve = async {
        api.authorize(headers, browser::BROWSER).await?;
        let request = Request::parse(&uri)?;
        let mut selected = select(api, policy, revocations, headers, &request, true).await?;
        let prepared = prepare(&mut selected).await?;
        let current = select(api, policy, revocations, headers, &request, false).await?;
        if !selected.remains_current(&current) {
            return Err(browser::detail(
                StatusCode::CONFLICT,
                "Resource changed or destination already exists",
            ));
        }
        let size = prepared.opened.size();
        // The legacy materialization's validator is per response, not a
        // persistent source version. We publish none and treat If-Range as
        // a validation miss, sending the usual complete representation.
        let (start, length, partial) = if headers.contains_key(header::IF_RANGE) {
            (0, size, false)
        } else {
            range(headers, size).map_err(|mut denial| {
                denial.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                denial
            })?
        };
        let body = prepared.opened.part(start, length).await?;
        response(
            &prepared.name,
            &prepared.media,
            size,
            start,
            length,
            partial,
        )
        .body(body)
        .map_err(|_| provider_unavailable())
    }
    .await;
    serve.unwrap_or_else(|denial| denial)
}

fn provider_unavailable() -> Response {
    browser::detail(StatusCode::BAD_GATEWAY, "Resource provider unavailable")
}

fn file_error(error: std::io::Error) -> Response {
    if error.kind() == std::io::ErrorKind::NotFound {
        browser::unavailable()
    } else {
        provider_unavailable()
    }
}

fn response(
    name: &str,
    media: &str,
    size: u64,
    start: u64,
    length: u64,
    partial: bool,
) -> axum::http::response::Builder {
    let base = media
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let source = source_code(name, &base);
    let encoded = quoted(name, false);
    let disposition = if !source && encoded == name {
        format!("attachment; filename=\"{name}\"")
    } else {
        format!("attachment; filename*=utf-8''{encoded}")
    };
    let mime = if source {
        "text/plain; charset=utf-8".to_owned()
    } else if base.starts_with("text/") && !media.to_ascii_lowercase().contains("charset=") {
        format!("{media}; charset=utf-8")
    } else {
        media.to_owned()
    };
    let mime = HeaderValue::from_str(&mime)
        .ok()
        .filter(|header| !header.is_empty())
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let mut response = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, length);
    if partial {
        response = response.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + length - 1),
        );
    }
    response
}
