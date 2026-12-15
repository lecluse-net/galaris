//! Export a supplied snapshot and authorized immutable attachments without
//! saving a revision or dereferencing arbitrary URIs in the supplied HTML.
use super::*;
use axum::{
    extract::{DefaultBodyLimit, rejection::JsonRejection},
    http::header, response::{IntoResponse, Response}, routing::post,
};
use crate::core::storage::{configured_file_root, read_immutable_file};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MAX_SNAPSHOT: usize = 12_000_000;
const MAX_BUNDLE: usize = 64_000_000;

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/export-bundle", post(export))
        .layer(DefaultBodyLimit::max(6 * MAX_SNAPSHOT + 1024))
}

#[derive(Deserialize)]
struct Snapshot {
    html: String,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn too_large() -> ApiError {
    invalid("The document bundle exceeds the 64 MB limit")
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Document attachment storage unavailable")
}

async fn export(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path(document): Path<Uuid>, Query(scope): Query<Context>,
    body: Result<Json<Snapshot>, JsonRejection>,
) -> Result<Response, ApiError> {
    let (mut tx, manifest) = manifest(&state, &actor, &headers, document, scope).await?;
    if manifest.protected || matches!(manifest.document_format.as_str(), "dataset" | "process") {
        return Err(invalid("A document is required"));
    }
    let html = body.map_err(|_| invalid("Invalid snapshot"))?.0.html;
    if html.is_empty() || html.len() > MAX_SNAPSHOT {
        return Err(invalid("The document snapshot exceeds the 12 MB limit"));
    }
    let prefix = format!("document://{document}/attachments/");
    let referenced: HashSet<_> = html.split(&prefix).skip(1)
        .filter_map(|suffix| suffix.get(..36)).collect();
    let mut files: Vec<_> = entries(manifest.active).chain(entries(manifest.retained)
        .filter(|file| referenced.contains(file.id.to_string().as_str()))).collect();
    files.sort_by_key(|file| (file.created_at, file.id));
    let ids: Vec<_> = files.iter().map(|file| file.id).collect();
    let rows: Vec<(Uuid,String,i64)> = sqlx::query_as(
        "SELECT a.id,f.name,f.size_bytes FROM public.document_attachments a
         JOIN public.files f ON f.id=a.id AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
         WHERE a.document_id=$1 AND a.id=ANY($2)
           AND EXISTS (SELECT FROM public.file_context_access r
                       WHERE r.file_id=a.id AND r.in_document AND (r.user_id=$3 OR r.agent_id=$4))
         FOR SHARE OF a,f"
    ).bind(document).bind(&ids).bind(scope.agent_id.is_none().then_some(actor.user.id))
    .bind(scope.agent_id).fetch_all(&mut *tx).await?;
    let mut resolved: BTreeMap<_,_> = rows.into_iter().map(|(id,name,size)| (id,(name,size))).collect();
    if resolved.len() != files.len() {
        return Err(missing());
    }
    // Count actual stored sizes, even when a historical manifest understates one.
    let mut remaining = MAX_BUNDLE;
    let mut links = BTreeMap::new();
    let mut parts = Vec::new();
    for file in files {
        let (name, size) = resolved.remove(&file.id).ok_or_else(missing)?;
        let size = usize::try_from(size).map_err(|_| too_large())?;
        remaining = remaining.checked_sub(size).filter(|left| *left >= html.len()).ok_or_else(too_large)?;
        let basename = name.rsplit(['/', '\\']).next().ok_or_else(missing)?;
        let path = format!("attachments/{}-{basename}", file.id);
        let root = configured_file_root().ok_or_else(unavailable)?;
        let bytes = read_immutable_file(&mut tx, &root, file.id).await.map_err(|_| unavailable())?;
        links.insert(file.id.to_string(), quote(&path));
        parts.push((path, bytes));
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
            if output.len() > remaining {
                return Err(too_large());
            }
        }
        output.push_str(rest);
        if output.len() > remaining {
            return Err(too_large());
        }
        parts.push(("document.html".into(),output.into_bytes()));
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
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
