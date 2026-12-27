//! Export a supplied snapshot and authorized immutable attachments without
//! saving a revision or dereferencing arbitrary URIs in the supplied HTML.
use super::*;
use axum::{
    extract::{DefaultBodyLimit, rejection::JsonRejection},
    http::header, response::{IntoResponse, Response}, routing::post,
};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/export-bundle", post(export))
        .layer(DefaultBodyLimit::disable())
}

#[derive(Deserialize)]
struct Snapshot {
    html: String,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Document attachment storage unavailable")
}

async fn export(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path(document): Path<Uuid>, Query(scope): Query<Context>,
    body: Result<Json<Snapshot>, JsonRejection>,
) -> Result<Response, ApiError> {
    let (mut tx, manifest) = manifest(&state, &actor, &headers, document, scope, true).await?;
    if manifest.protected || matches!(manifest.document_format.as_str(), "dataset" | "process") {
        return Err(invalid("A document is required"));
    }
    let html = body.map_err(|_| invalid("Invalid snapshot"))?.0.html;
    if html.is_empty() {
        return Err(invalid("Expected a document snapshot"));
    }
    let prefix = format!("document://{document}/attachments/");
    let referenced: HashSet<_> = html.split(&prefix).skip(1)
        .filter_map(|suffix| suffix.get(..36)).collect();
    let mut files: Vec<_> = entries(manifest.active).chain(entries(manifest.retained)
        .filter(|file| referenced.contains(file.id.to_string().as_str()))).collect();
    files.sort_by_key(|file| (file.created_at, file.id));
    let mut resolved = stored::lock(&mut tx, document, actor.user.id, scope.agent_id, &files).await?;
    if resolved.len() != files.len() {
        return Err(missing());
    }
    let mut links = BTreeMap::new();
    let mut parts = Vec::new();
    if !files.is_empty() {
        let volume = stored::Volume::select(&mut tx).await.map_err(|_| unavailable())?;
        for file in files {
            let item = resolved.remove(&file.id).ok_or_else(missing)?;
            let basename = item.name.rsplit(['/', '\\']).next().ok_or_else(missing)?;
            let path = format!("attachments/{}-{basename}", file.id);
            let bytes = volume.read(&item).await.map_err(|_| unavailable())?;
            links.insert(file.id.to_string(), quote(&path));
            parts.push((path, bytes));
        }
    }
    tx.commit().await?;
    let bytes = tokio::task::spawn_blocking(move || {
        let mut output = String::new();
        let mut rest = html.as_str();
        while let Some((before,after)) = rest.split_once(&prefix) {
            output.push_str(before);
            if let Some(link) = after.get(..36).and_then(|id| links.get(id)) {
                output.push_str(link);
                rest = &after[36..];
            } else {
                output.push_str(&prefix);
                rest = after;
            }
        }
        output.push_str(rest);
        parts.push(("document.html".into(),output.into_bytes()));
        let mut zip = ZipWriter::new(Cursor::new(Vec::new())).set_auto_large_file();
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (path,bytes) in parts {
            zip.start_file(path,options).map_err(|_| ApiError::internal())?;
            zip.write_all(&bytes).map_err(|_| ApiError::internal())?;
        }
        zip.finish().map(|out| out.into_inner()).map_err(|_| ApiError::internal())
    }).await.map_err(|_| ApiError::internal())??;
    Ok(([
        (header::CACHE_CONTROL,"no-store"),
        (header::CONTENT_TYPE,"application/zip"),
        (header::CONTENT_DISPOSITION,"attachment; filename=\"document.zip\""),
    ],bytes).into_response())
}

fn quote(path: &str) -> String {
    let mut output = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/_.-~".contains(&byte) {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}
