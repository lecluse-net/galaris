//! Private uploads share the immutable store and its anonymous staging files.
use std::path::PathBuf;

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Multipart, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    storage::{DiskError, DiskIdentity, FileRegistration, StagedFile, configured_file_root, parse_resource_limit},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    routes_with_root(configured_file_root())
}

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes_with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route("/api/file-share/files", post(upload))
        .layer(Extension(Root(root)))
        .layer(DefaultBodyLimit::disable())
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}

fn storage_error(error: DiskError) -> ApiError {
    match error {
        DiskError::Database(cause) => cause.into(),
        _ => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "File storage unavailable"),
    }
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Expected one uploaded file",
    )
}

fn oversized() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Managed file exceeds its upload limit",
    )
}

async fn admit(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    root: &Option<PathBuf>,
) -> Result<(Transaction<'static, Postgres>, DiskIdentity, u64), ApiError> {
    let mut tx = super::access::for_agent(state, actor, headers, agent, &["FILE_EDIT"]).await?;
    let root = root
        .as_deref()
        .ok_or_else(|| storage_error(DiskError::Unavailable))?;
    let (disk, raw) = DiskIdentity::select_with_limit(&mut tx, root)
        .await
        .map_err(storage_error)?;
    Ok((tx, disk, parse_resource_limit(raw) as u64))
}

async fn upload(
    State(state): State<AppState>,
    context: crate::app::dream::events::Context,
    actor: Actor,
    headers: HeaderMap,
    Extension(Root(root)): Extension<Root>,
    query: Result<Query<Agent>, QueryRejection>,
    mut input: Multipart,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Query(agent) =
        query.map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent"))?;
    let agent = agent.agent_id;
    let (tx, disk, limit) = admit(&state, &actor, &headers, agent, &root).await?;
    tx.commit().await?;
    let mut field = loop {
        let candidate = input
            .next_field()
            .await
            .map_err(|_| invalid())?
            .ok_or_else(invalid)?;
        if candidate.name() == Some("upload") && candidate.file_name().is_some() {
            break candidate;
        }
    };
    let raw = field
        .file_name()
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    let name: String = if raw.is_empty() {
        "file".into()
    } else {
        raw.chars().take(512).collect()
    };
    if name.chars().any(char::is_control) || matches!(name.as_str(), "." | "..") {
        return Err(invalid());
    }
    let media = field
        .content_type()
        .and_then(super::managed::usable_media_type)
        .or_else(|| mime_guess::from_path(&name).first_raw())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let mut staged = disk.stage(limit).await.map_err(storage_error)?;
    while let Some(bytes) = field.chunk().await.map_err(|_| invalid())? {
        if bytes.len() as u64 > limit - staged.size() {
            return Err(oversized());
        }
        staged.write(&bytes).await.map_err(storage_error)?;
    }
    drop(field);
    while let Some(other) = input.next_field().await.map_err(|_| invalid())? {
        // This endpoint returns one file. Do not silently drop a second upload.
        if other.name() == Some("upload") && other.file_name().is_some() {
            return Err(invalid());
        }
    }

    // Recheck both the owner and the upload budget after a potentially slow transfer.
    let (mut tx, disk, current) = admit(&state, &actor, &headers, agent, &root).await?;
    let size = staged.size();
    if size > current {
        return Err(oversized());
    }
    let digest = staged.sha256();
    let id = Uuid::new_v4();
    super::managed::register(&mut tx, agent, FileRegistration {
        id,
        name: &name,
        media_type: &media,
        size_bytes: size,
        sha256: &digest,
        created_by: Some(actor.user.id),
    }).await?;
    let mut batch = crate::app::dream::events::Batch::new(context);
    batch.record(crate::app::dream::events::FILE_CREATED, "file_share", id, Some(id), Some(actor.user.id));
    batch.commit_with(tx, move |tx| {
        StagedFile::commit_uploads(tx, [(staged, disk, id)], storage_error)
    }).await?;
    Ok((
        StatusCode::CREATED,
        Json(descriptor(id, &name, &media, size, &digest, true, true)),
    ))
}

pub(super) fn descriptor(
    id: Uuid,
    name: &str,
    media: &str,
    size: u64,
    digest: &str,
    can_rename: bool,
    can_delete: bool,
) -> Value {
    let uri = format!("file://{id}");
    let mut capabilities = vec!["info", "read", "copy"];
    if can_delete {
        capabilities.push("delete");
    }
    let mut metadata = json!({"can_rename":can_rename});
    let suffix = std::path::Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if media == "application/pdf"
        || media.starts_with("text/")
        || matches!(
            suffix.as_str(),
            "doc"
                | "docx"
                | "odt"
                | "rtf"
                | "odg"
                | "odp"
                | "ppt"
                | "pptx"
                | "xls"
                | "xlsx"
                | "ods"
                | "pdf"
                | "md"
                | "html"
                | "htm"
                | "epub"
                | "txt"
                | "csv"
                | "tsv"
                | "json"
                | "xml"
        )
    {
        capabilities.push("search");
        metadata["content_search"] =
            json!({"tool":"file_search","uri":uri,"modes":["text","semantic"],"exhaustive":false});
    }
    json!({
        "uri":uri,"entry_name":id,"name":name,"media_type":media,"size":size,"checksum":digest,
        "is_collection":false,"capabilities":capabilities,"metadata":metadata,"indexing_status":"excluded",
        "label_code":null,"modified_at":null,"revision":null,"lock_version":null,"etag":null
    })
}
