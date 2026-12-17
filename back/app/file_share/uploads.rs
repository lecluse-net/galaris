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
    params::stored_value_in,
    storage::{DiskError, DiskIdentity, StagedFile, configured_file_root, file_key},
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
    let disk = DiskIdentity::select(&mut tx, root)
        .await
        .map_err(storage_error)?;
    let limit = stored_value_in(&mut *tx, "MEMORY_RESOURCE_MAX_BYTES")
        .await?
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value >= 1024)
        .unwrap_or(100_000_000);
    Ok((tx, disk, limit as u64))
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
    let mut field = input
        .next_field()
        .await
        .map_err(|_| invalid())?
        .filter(|field| field.name() == Some("upload") && field.file_name().is_some())
        .ok_or_else(invalid)?;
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
        .and_then(|v| v.split(';').next())
        .unwrap_or_else(|| {
            mime_guess::from_path(&name)
                .first_raw()
                .unwrap_or("application/octet-stream")
        })
        .trim()
        .to_owned();
    if media.len() > 255 || !media.contains('/') || media.chars().any(char::is_control) {
        return Err(invalid());
    }
    let mut staged = disk.stage(limit).await.map_err(storage_error)?;
    while let Some(bytes) = field.chunk().await.map_err(|_| invalid())? {
        if bytes.len() as u64 > limit - staged.size() {
            return Err(oversized());
        }
        staged.write(&bytes).await.map_err(storage_error)?;
    }
    drop(field);
    if input.next_field().await.map_err(|_| invalid())?.is_some() {
        return Err(invalid());
    }

    // Recheck both the owner and the upload budget after a potentially slow transfer.
    let (mut tx, disk, current) = admit(&state, &actor, &headers, agent, &root).await?;
    let size = staged.size();
    if size > current {
        return Err(oversized());
    }
    let digest = staged.sha256();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.files (id,name,original_name,media_type,size_bytes,sha256,backend,storage_key,created_by)
         VALUES ($1,$2,$2,$3,$4,$5,'disk',$6,$7)"
    ).bind(id).bind(&name).bind(&media).bind(size as i64).bind(&digest).bind(file_key(id)).bind(actor.user.id)
        .execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.file_owners(id,file_id,agent_id) VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(id)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(id)
        .bind(format!("agent-file://{agent}/{id}"))
        .execute(&mut *tx)
        .await?;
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
