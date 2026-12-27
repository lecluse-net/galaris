//! Binary Memory bodies use the same verified file store as historical revisions.
use super::*;
use crate::core::events::{self, Fact};
#[cfg(target_os = "linux")]
use crate::core::storage::{
    DiskError, DiskIdentity, FileRegistration, StagedFile, configured_file_root,
    parse_resource_limit,
};

pub(super) struct Pending {
    #[cfg(target_os = "linux")]
    file: (StagedFile, DiskIdentity, Uuid),
}

#[cfg(target_os = "linux")]
fn storage_error(error: DiskError) -> ApiError {
    match error {
        DiskError::Database(e) => e.into(),
        _ => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Memory storage unavailable.",
        ),
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn stage(
    tx: &mut Transaction<'_, Postgres>,
    draft: &Draft,
    user: i32,
) -> Result<Option<Pending>, ApiError> {
    let items::Body::Binary { id, bytes } = &draft.fields.body else {
        return Ok(None);
    };
    let root = configured_file_root().ok_or_else(|| storage_error(DiskError::Unavailable))?;
    let (disk, quota) = DiskIdentity::select_with_limit(tx, &root)
        .await
        .map_err(storage_error)?;
    let limit = parse_resource_limit(quota) as u64;
    if bytes.len() as u64 > limit {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Memory resource exceeds the configured storage limit.",
        ));
    }
    let mut file = disk.stage(limit).await.map_err(storage_error)?;
    file.write(bytes).await.map_err(storage_error)?;
    let hash = file.sha256();
    FileRegistration {
        id: *id,
        name: &id.to_string(),
        media_type: &draft.fields.media_type,
        size_bytes: file.size(),
        sha256: &hash,
        created_by: Some(user),
    }
    .register(tx, None)
    .await?;
    Ok(Some(Pending {
        file: (file, disk, *id),
    }))
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn stage(
    _: &mut Transaction<'_, Postgres>,
    draft: &Draft,
    _: i32,
) -> Result<Option<Pending>, ApiError> {
    if matches!(draft.fields.body, items::Body::Binary { .. }) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Memory storage unavailable.",
        ));
    }
    Ok(None)
}

pub(super) async fn finish(
    tx: Transaction<'_, Postgres>,
    pending: Option<Pending>,
    event: Fact,
    changed: bool,
) -> Result<(), ApiError> {
    #[cfg(target_os = "linux")]
    if let Some(pending) = pending {
        return events::commit_with(tx, vec![event], move |tx| {
            StagedFile::commit_uploads(tx, [pending.file], storage_error)
        })
        .await;
    }
    event.commit_if(tx, changed).await?;
    Ok(())
}
