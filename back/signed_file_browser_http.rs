//! Compose the authenticated File Sharing browser with effective signed HTTP providers.

use std::{io::SeekFrom, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_for_read;
use galaris_authorize::role_privileges::effective_codes;
use galaris_connection::directory::{ActiveFileAccount, active_http_file_account};
use galaris_database::query;
use galaris_file_share::http_files::{Entry, Failure, HttpFiles, validate};
use galaris_http::{ApplicationReads, query_fields, reject_method};
use galaris_params::ParameterEncryption;
use galaris_plugin::{
    admin::CatalogueRevocations,
    document_projection::HostPolicy,
    file_projection,
    preview_projection::{self, Preview},
};
use galaris_services::rest_catalogue::external_file_code;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

#[path = "document_file_browser_http.rs"]
mod document_file_browser_http;
#[path = "document_browser_content_http.rs"]
mod document_browser_content_http;

const PRIVILEGES: &[&str] = &["FILE_ACCESS", "FILE_EDIT"];
const LIMIT_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub(super) fn router(
    api: ApplicationReads,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
) -> Router {
    let encryption = std::env::var("ENCRYPTION_MASTER_KEY")
        .ok()
        .filter(|value| {
            std::env::var("APP_ENV").as_deref() == Ok("dev") || value.trim().chars().count() >= 32
        })
        .and_then(|value| ParameterEncryption::new(&value).ok())
        .map(Arc::new);
    Router::new()
        .route(
            "/api/file-share/browser/schemes",
            get(schemes).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/file-share/browser/info",
            get(info).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/file-share/browser/entries",
            get(entries).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/file-share/browser/content",
            get(content).head(reject_method).fallback(reject_method),
        )
        .with_state(Context {
            api,
            policy,
            revocations,
            encryption,
        })
}

fn failure(status: StatusCode, message: &'static str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn unavailable() -> Response {
    failure(StatusCode::NOT_FOUND, "Resource unavailable")
}

fn invalid() -> Response {
    failure(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Unsupported resource operation or invalid reference",
    )
}

fn upstream(error: Failure) -> Response {
    match error {
        Failure::NotFound | Failure::Rejected => unavailable(),
        Failure::NotDirectory | Failure::InvalidCursor | Failure::TooLarge => invalid(),
        Failure::Upstream => failure(StatusCode::BAD_GATEWAY, "Resource provider unavailable"),
    }
}

fn storage() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(super) fn quoted(text: &str, path: bool) -> String {
    use std::fmt::Write as _;
    let mut result = String::new();
    for byte in text.bytes() {
        let safe = byte.is_ascii_alphanumeric()
            || b"-_.~".contains(&byte)
            || path && b"/!$&'()*+,;=:@".contains(&byte);
        if safe {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
}

fn decode_path(raw: &str) -> Option<String> {
    let raw = raw.trim().replace('\\', "/");
    if raw.contains(['?', '#']) {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let first = char::from(bytes.next()?).to_digit(16)?;
            let second = char::from(bytes.next()?).to_digit(16)?;
            out.push((first * 16 + second) as u8);
        } else {
            out.push(byte);
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if decoded
        .chars()
        .any(|character| character.is_control() || matches!(character, '\\' | '%'))
    {
        return None;
    }
    let mut normalized = Vec::new();
    for part in decoded.split('/') {
        match part {
            "." | "" => continue,
            ".." => return None,
            part => normalized.push(part),
        }
    }
    Some(normalized.join("/"))
}

fn resource_uri(scheme: &str, path: &str, collection: bool) -> String {
    let path = quoted(path.trim_matches('/'), true);
    let slash = if collection && !path.is_empty() {
        "/"
    } else {
        ""
    };
    format!("{scheme}://{path}{slash}")
}

fn descriptor(scheme: &str, entry: &Entry) -> Value {
    let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
    json!({
        "uri": resource_uri(scheme, &entry.path, entry.is_dir),
        "name": name, "entry_name": if name.is_empty() { scheme } else { name },
        "label_code": null, "is_collection": entry.is_dir, "media_type": entry.mime_type,
        "size": entry.size, "modified_at": null, "revision": null, "lock_version": null,
        "checksum": null, "etag": entry.etag, "indexing_status": "excluded", "metadata": {},
        "capabilities": if entry.is_dir { &["info","list"][..] } else { &["copy","info","read"][..] },
    })
}

struct Input {
    agent: i32,
    scheme: String,
    path: String,
    collection: bool,
    limit: usize,
    cursor: Option<String>,
    preview: bool,
}

impl Input {
    fn parse(uri: &Uri) -> Result<Self, Response> {
        let query = query_fields(uri.query());
        let Some(agent) = query
            .get("agent_id")
            .and_then(|value| value.trim().parse::<i32>().ok())
        else {
            return Err(invalid());
        };
        let Some(reference) = query
            .get("uri")
            .filter(|value| value.chars().count() <= 4096)
        else {
            return Err(invalid());
        };
        let Some((scheme, path)) = reference.trim().split_once("://") else {
            return Err(invalid());
        };
        let scheme = scheme.to_ascii_lowercase();
        if !external_file_code(&scheme) {
            // Other owners' resource schemes are not served by this adapter.
            return Err(unavailable());
        }
        let collection = path.trim().ends_with(['/', '\\']);
        let Some(path) = decode_path(path) else {
            return Err(invalid());
        };
        let limit = match query.get("limit") {
            None => 50,
            Some(value) => value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|value| (1..=500).contains(value))
                .ok_or_else(invalid)?,
        };
        let cursor = query.get("cursor").cloned();
        if cursor
            .as_ref()
            .is_some_and(|value| value.chars().count() > 8192)
        {
            return Err(invalid());
        }
        let preview = match query.get("preview").map(|value| value.to_ascii_lowercase()) {
            None => true,
            Some(value) if matches!(value.as_str(), "true" | "1" | "yes" | "on" | "y" | "t") => {
                true
            }
            Some(value) if matches!(value.as_str(), "false" | "0" | "no" | "off" | "n" | "f") => {
                false
            }
            Some(_) => return Err(invalid()),
        };
        Ok(Self {
            agent,
            scheme,
            path,
            collection,
            limit,
            cursor,
            preview,
        })
    }
}

struct Binding {
    account: ActiveFileAccount,
    digest: String,
    definition: String,
}

async fn resolve(
    context: &Context,
    headers: &HeaderMap,
    input: &Input,
) -> Result<Binding, Response> {
    let mut snapshot = context.api.pool().begin().await.map_err(|_| storage())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await
        .map_err(|_| storage())?;
    let identity = context
        .api
        .authorize_on(&mut snapshot, headers, PRIVILEGES)
        .await?;
    let codes = effective_codes(&mut snapshot, identity.user_id, identity.role_id)
        .await
        .map_err(|_| storage())?;
    if !managed_for_read(&mut snapshot, input.agent, identity.user_id, &codes)
        .await
        .map_err(|_| storage())?
    {
        return Err(failure(StatusCode::NOT_FOUND, "Agent not found"));
    }
    let account = active_http_file_account(&mut snapshot, input.agent, &input.scheme)
        .await
        .map_err(|_| storage())?
        .ok_or_else(invalid)?;
    let selection = file_projection::read(
        &mut snapshot,
        &context.policy,
        &context.revocations,
        None,
        Some(&account.provider),
        validate,
    )
    .await
    .map_err(|_| storage())?;
    let mut found = selection.into_iter().filter_map(|mut selection| {
        let definition = selection.protocols.remove(&account.provider)?;
        Some((selection.digest, definition))
    });
    let Some((digest, definition)) = found.next().filter(|_| found.next().is_none()) else {
        return Err(invalid());
    };
    snapshot.commit().await.map_err(|_| storage())?;
    Ok(Binding {
        account,
        digest,
        definition,
    })
}

impl Binding {
    fn client(&self, context: &Context) -> Result<HttpFiles, Response> {
        let encryption = context.encryption.as_ref().ok_or_else(storage)?;
        let stored = &self.account.stored_token;
        let token = match encryption.decrypt_credential(stored) {
            Ok(token) => token,
            // A historical plaintext value is accepted on its existing
            // configured account, not if its encrypted value is damaged.
            Err(_) if !stored.starts_with("gAAAA") => stored.clone(),
            Err(_) => return Err(invalid()),
        };
        HttpFiles::new(&self.definition, &self.account.base_url, token).map_err(upstream)
    }

    async fn recheck(
        &self,
        context: &Context,
        headers: &HeaderMap,
        input: &Input,
    ) -> Result<(), Response> {
        let current = resolve(context, headers, input).await?;
        if self.account != current.account || self.digest != current.digest {
            return Err(unavailable());
        }
        Ok(())
    }
}

async fn begin(
    context: &Context,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<(Input, Binding), Response> {
    context.api.authorize(headers, PRIVILEGES).await?;
    let input = Input::parse(uri)?;
    let binding = resolve(context, headers, &input).await?;
    Ok((input, binding))
}

async fn info(State(context): State<Context>, headers: HeaderMap, uri: Uri) -> Response {
    if document_file_browser_http::handles(&uri) {
        return document_file_browser_http::info(&context.api, &headers, uri).await;
    }
    let result = async {
        let (input, binding) = begin(&context, &headers, &uri).await?;
        let entry = binding
            .client(&context)?
            .info(&input.path)
            .await
            .map_err(upstream)?;
        binding.recheck(&context, &headers, &input).await?;
        Ok::<_, Response>(Json(descriptor(&input.scheme, &entry)).into_response())
    }
    .await;
    result.unwrap_or_else(|denial| denial)
}

async fn entries(State(context): State<Context>, headers: HeaderMap, uri: Uri) -> Response {
    if document_file_browser_http::handles(&uri) {
        return document_file_browser_http::entries(&context.api, &headers, uri).await;
    }
    let result = async {
        let (input, binding) = begin(&context, &headers, &uri).await?;
        let listing = binding.client(&context)?.list(&input.path, false, input.limit, input.cursor.as_deref())
            .await.map_err(upstream)?;
        binding.recheck(&context, &headers, &input).await?;
        let entries = listing.entries.iter().map(|entry| descriptor(&input.scheme, entry)).collect::<Vec<_>>();
        Ok::<_, Response>(Json(json!({
            "uri":resource_uri(&input.scheme, &input.path, input.collection), "entries":entries, "ancestors":[],
            "indexing_status":"excluded", "truncated":listing.truncated, "next_cursor":listing.next_cursor,
        })).into_response())
    }.await;
    result.unwrap_or_else(|denial| denial)
}

async fn schemes(State(context): State<Context>, headers: HeaderMap, uri: Uri) -> Response {
    document_file_browser_http::schemes(&context.api, &headers, uri).await
}

fn media(entry: &Entry, preview: bool) -> Result<HeaderValue, Response> {
    let path = entry.path.to_ascii_lowercase();
    let mime = entry.mime_type.trim().to_ascii_lowercase();
    let passive = matches!(
        mime.as_str(),
        "text/plain"
            | "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "audio/mpeg"
            | "audio/ogg"
            | "audio/wav"
            | "video/mp4"
            | "video/webm"
    );
    // Active source is always inert. Do not silently substitute a raw response
    // for a preview that depends on a non-native converter.
    let known_browser_source = matches!(
        path.rsplit('.').next().unwrap_or(""),
        "txt" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "mp3" | "ogg" | "wav" | "mp4" | "webm"
    );
    if preview && !(passive && known_browser_source) {
        return Err(invalid());
    }
    let content_type = if passive && known_browser_source {
        mime.as_str()
    } else {
        "application/octet-stream"
    };
    HeaderValue::from_str(content_type).map_err(|_| invalid())
}

async fn selected_preview(context: &Context, filename: &str) -> Result<Option<Preview>, Response> {
    let mut snapshot = context.api.pool().begin().await.map_err(|_| storage())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await
        .map_err(|_| storage())?;
    let entries = preview_projection::read(
        &mut snapshot,
        &context.policy,
        &context.revocations,
        None,
        Some(filename),
    )
    .await
    .map_err(|_| storage())?;
    snapshot.commit().await.map_err(|_| storage())?;
    Ok(entries.into_iter().next())
}

async fn recheck_preview(
    context: &Context,
    filename: &str,
    digest: &str,
    code: &str,
) -> Result<(), Response> {
    if selected_preview(context, filename)
        .await?
        .is_none_or(|current| current.digest != digest || current.code != code)
    {
        return Err(unavailable());
    }
    Ok(())
}

async fn convert_preview(
    context: &Context,
    headers: &HeaderMap,
    input: &Input,
    binding: &Binding,
    client: &HttpFiles,
    filename: &str,
    preview: Preview,
) -> Result<Response, Response> {
    let mut response = client
        .download(&input.path, preview.max_input_bytes as u64)
        .await
        .map_err(upstream)?;
    let mut source = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(upstream)? {
        source.extend_from_slice(bytes.as_ref());
    }
    // Both the source account and winning signed converter must still be
    // effective after downloading, and again before any result is delivered.
    let digest = preview.digest.clone();
    let code = preview.code.clone();
    binding.recheck(context, headers, input).await?;
    recheck_preview(context, filename, &digest, &code).await?;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || preview.convert(&source)),
    )
    .await
    .map_err(|_| invalid())?
    .map_err(|_| storage())?
    .map_err(|_| invalid())?;
    binding.recheck(context, headers, input).await?;
    recheck_preview(context, filename, &digest, &code).await?;
    let size = result.len() as u64;
    let (start, length, partial) = range(headers, size)?;
    let mime = HeaderValue::from_static("text/plain; charset=utf-8");
    let body = Body::from(Bytes::from(result).slice(start as usize..(start + length) as usize));
    attachment(mime, "preview.txt", size, start, length, partial)
        .body(body)
        .map_err(|_| storage())
}

async fn content(State(context): State<Context>, headers: HeaderMap, uri: Uri) -> Response {
    if document_file_browser_http::handles(&uri) {
        return document_browser_content_http::content(&context.api, &context.policy, &context.revocations, &headers, uri).await;
    }
    let result = async {
        let (input, binding) = begin(&context, &headers, &uri).await?;
        let client = binding.client(&context)?;
        let entry = client.info(&input.path).await.map_err(upstream)?;
        if entry.is_dir {
            return Err(upstream(Failure::Upstream));
        }
        let filename = entry.path.rsplit('/').next().unwrap_or("resource");
        if input.preview
            && let Some(preview) = selected_preview(&context, filename).await?
        {
            return convert_preview(
                &context, &headers, &input, &binding, &client, filename, preview,
            )
            .await;
        }
        let media_type = media(&entry, input.preview)?;
        let mut body = client
            .download(&input.path, LIMIT_BYTES)
            .await
            .map_err(upstream)?;
        let file = tempfile::tempfile().map_err(|_| storage())?;
        let mut file = tokio::fs::File::from_std(file);
        let mut size = 0u64;
        while let Some(bytes) = body.chunk().await.map_err(upstream)? {
            file.write_all(bytes.as_ref())
                .await
                .map_err(|_| storage())?;
            size += bytes.as_ref().len() as u64;
        }
        file.flush().await.map_err(|_| storage())?;
        binding.recheck(&context, &headers, &input).await?;
        let (start, length, partial) = range(&headers, size)?;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| storage())?;
        attachment(media_type, filename, size, start, length, partial)
            .body(Body::from_stream(ReaderStream::new(file.take(length))))
            .map_err(|_| storage())
    }
    .await;
    result.unwrap_or_else(|denial| denial)
}

fn attachment(
    media_type: HeaderValue,
    filename: &str,
    size: u64,
    start: u64,
    length: u64,
    partial: bool,
) -> axum::http::response::Builder {
    let disposition = format!("attachment; filename*=utf-8''{}", quoted(filename, false));
    let mut out = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, media_type)
        .header(header::CONTENT_LENGTH, length)
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if partial {
        out = out.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + length - 1),
        );
    }
    out
}

pub(super) fn range(headers: &HeaderMap, size: u64) -> Result<(u64, u64, bool), Response> {
    let Some(value) = headers.get(header::RANGE) else {
        return Ok((0, size, false));
    };
    let rejected = || {
        (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{size}"))],
        )
            .into_response()
    };
    let (lo, hi) = value
        .to_str()
        .ok()
        .and_then(|raw| raw.strip_prefix("bytes="))
        .and_then(|raw| raw.split_once('-'))
        .ok_or_else(rejected)?;
    if size == 0 {
        return Err(rejected());
    }
    if lo.is_empty() {
        let suffix = hi
            .parse::<u64>()
            .ok()
            .filter(|length| *length > 0)
            .ok_or_else(rejected)?
            .min(size);
        return Ok((size - suffix, suffix, true));
    }
    let lo = lo
        .parse::<u64>()
        .ok()
        .filter(|start| *start < size)
        .ok_or_else(rejected)?;
    let hi = if hi.is_empty() {
        size - 1
    } else {
        hi.parse::<u64>()
            .ok()
            .filter(|end| *end >= lo)
            .ok_or_else(rejected)?
            .min(size - 1)
    };
    Ok((lo, hi - lo + 1, true))
}
