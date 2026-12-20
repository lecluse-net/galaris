//! Recheck launch authority and input revision after streaming into an
//! anonymous file. Publish only after all logical checks succeed.
use super::*;
use crate::core::storage::{self, DiskError, DiskIdentity};
use axum::{
    Extension,
    extract::{DefaultBodyLimit, Multipart, Query, rejection::QueryRejection},
    routing::post,
};
use std::path::PathBuf;

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/runs/{id}/inputs/{name}/file",
            post(upload),
        )
        .layer(DefaultBodyLimit::disable())
        .layer(Extension(Root(root)))
}

#[derive(Deserialize)]
struct Revision {
    expected_revision: i32,
}

fn disk_error(error: DiskError) -> ApiError {
    match error {
        DiskError::Database(cause) => cause.into(),
        _ => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Process attachment storage unavailable",
        ),
    }
}

async fn admit(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    name: &str,
    expected: i32,
    root: &std::path::Path,
) -> Result<(Draft, DiskIdentity, u64), ApiError> {
    let run = locked(tx, actor, headers, id, expected).await?;
    let draft = draft(tx, actor, headers, run).await?;
    if !draft.names.iter().any(|key| key == name)
        || !draft
            .variables
            .iter()
            .any(|v| v["name"] == name && v["type"] == "File")
    {
        return Err(bad("Only a selected File input accepts an upload"));
    }
    let (disk, limit) = DiskIdentity::select_with_limit(tx, root).await.map_err(disk_error)?;
    let limit = limit
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n >= 1024)
        .unwrap_or(100_000_000);
    Ok((draft, disk, limit))
}

async fn upload(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(Root(root)): Extension<Root>,
    Path((id, name)): Path<(Uuid, String)>,
    query: Result<Query<Revision>, QueryRejection>,
    mut input: Multipart,
) -> Result<Json<Value>, ApiError> {
    let expected = query
        .map_err(|_| bad("Invalid input revision"))?
        .0
        .expected_revision;
    let root = root.ok_or_else(|| disk_error(DiskError::Unavailable))?;
    let mut tx = state.pool.begin().await?;
    let (_, disk, limit) = admit(&mut tx, &actor, &headers, id, &name, expected, &root).await?;
    tx.commit().await?;
    let invalid = || bad("Expected one uploaded file");
    let mut field = input
        .next_field()
        .await
        .map_err(|_| invalid())?
        .filter(|f| f.name() == Some("upload") && f.file_name().is_some())
        .ok_or_else(invalid)?;
    let raw = field
        .file_name()
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    let filename = if raw.is_empty() {
        "file".to_owned()
    } else {
        storage::display_name(&raw.chars().take(500).collect::<String>()).ok_or_else(invalid)?
    };
    let declared = field.content_type().unwrap_or_default().to_owned();
    let mut stage = disk.stage(limit).await.map_err(disk_error)?;
    let mut prefix = vec![];
    while let Some(bytes) = field.chunk().await.map_err(|_| invalid())? {
        if stage.size() + bytes.len() as u64 > limit {
            return Err(bad("Input upload exceeds its file limit"));
        }
        prefix.extend_from_slice(&bytes[..bytes.len().min(1024 * 1024 - prefix.len())]);
        stage.write(&bytes).await.map_err(disk_error)?;
    }
    drop(field);
    if input.next_field().await.map_err(|_| invalid())?.is_some() {
        return Err(invalid());
    }
    let media =
        crate::app::document::validate_attachment_media(&filename, &declared, &prefix, &mut stage)
            .await?;
    let mut tx = state.pool.begin().await?;
    let (draft, disk, limit) = admit(&mut tx, &actor, &headers, id, &name, expected, &root).await?;
    if stage.size() > limit {
        return Err(bad("Input upload exceeds its file limit"));
    }
    let (file, result) = draft
        .attach(&mut tx, &actor, name, &stage, &filename, &media)
        .await?;
    storage::StagedFile::commit_uploads(tx, [(stage, disk, file)], disk_error).await?;
    Ok(Json(result))
}

impl Draft {
    /// The run lock serializes attachment positions. A full run rolls back
    /// both the staged registration and alias before any bytes are published.
    async fn attach(
        self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        name: String,
        stage: &storage::StagedFile,
        filename: &str,
        media: &str,
    ) -> Result<(Uuid, Value), ApiError> {
        let id = self.run.id;
        let file = Uuid::new_v4();
        let uri = format!("galaris://processes/runs/{id}/attachments/{file}");
        stage.register(tx, file, filename, media, None, Some(&uri)).await?;
        let link = sqlx::query(
            "INSERT INTO public.process_run_files(id,run_id,file_id,uri,name,position,created_by)
             SELECT gen_random_uuid(),$1,$2,$3,$4,coalesce(max(position),-1)+1,$5
             FROM public.process_run_files WHERE run_id=$1 AND deleted_at IS NULL
             HAVING count(*)<500",
        )
        .bind(id)
        .bind(file)
        .bind(&uri)
        .bind(filename)
        .bind(actor.user.id)
        .execute(&mut **tx)
        .await?;
        if link.rows_affected() != 1 {
            return Err(bad("A run accepts at most 500 file references"));
        }
        let result = self.apply(tx, actor, Map::from_iter([(name, Value::String(uri))]), None)
            .await?;
        Ok((file, result))
    }
}
