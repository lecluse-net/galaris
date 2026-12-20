//! A Dataset attachment references its receiving Service. Only verified
//! immutable files also receive an alias, in the same commit as the reference.
use super::*;
use crate::{
    app::file_share,
    core::storage::{self, DiskError, configured_file_root},
};

async fn admit(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: i32,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = transaction(state, actor, headers, true).await?;
    if !permissions(&mut tx, actor, id, true).await?.can_write {
        return Err(unavailable());
    }
    super::super::create::lock_managed_agent(&mut tx, actor, agent)
        .await
        .map_err(|error| match error.status() {
            StatusCode::NOT_FOUND => forbidden("Agent not found in the current management scope."),
            _ => error,
        })?;
    Ok(tx)
}

fn storage_error(error: DiskError) -> ApiError {
    match error {
        DiskError::Database(cause) => cause.into(),
        _ => unavailable(),
    }
}

pub(crate) async fn attach(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: i32,
    input: &str,
    name: Option<&str>,
) -> Result<Value, ApiError> {
    let bad_uri = || invalid("An attachment references an exact resource");
    let (scheme, locator) = input.split_once("://").ok_or_else(bad_uri)?;
    let scheme = scheme.to_ascii_lowercase();
    let mut tx = admit(state, actor, headers, id, agent).await?;
    let (uri, item, file) = if scheme == "file" {
        let uri = format!("file://{}", locator.to_ascii_lowercase());
        let file = file_share::managed::file_id(&uri).ok_or_else(bad_uri)?;
        let root = configured_file_root().ok_or_else(unavailable)?;
        let source = file_share::open_managed_file(&mut tx, &root, agent, file).await?;
        let item = json!({"name":source.name,"media_type":source.media_type,
            "size":source.size,"checksum":source.sha256});
        (uri, item, Some(file))
    } else {
        // Never hold the Dataset write lock across a Service request. Recheck
        // live write access and the exact agent after the provider returns.
        tx.commit().await?;
        let uri = if scheme == "https" {
            format!("https://{locator}")
        } else {
            if locator.ends_with('/') {
                return Err(bad_uri());
            }
            let path = file_share::normalized_file_locator(locator).ok_or_else(bad_uri)?;
            format!("{scheme}://{path}")
        };
        let item = file_share::dataset_attachment(state, actor, headers, agent, &uri).await?;
        tx = admit(state, actor, headers, id, agent).await?;
        let file = storage::lock_alias(&mut tx, &uri).await?;
        (uri, item, file)
    };
    if let Some(file) = file {
        let root = configured_file_root().ok_or_else(unavailable)?;
        if !storage::verify_disk_file(&mut tx, &root, file).await.map_err(storage_error)? {
            return Err(invalid("Managed file identity conflicts with existing bytes"));
        }
    }
    let name: String = name
        .filter(|s| file.is_none() && !s.is_empty())
        .or_else(|| item["name"].as_str())
        .ok_or_else(bad_uri)?
        .chars()
        .take(512)
        .collect();
    let media = item["media_type"].as_str().ok_or_else(bad_uri)?;
    let size = item["size"]
        .as_u64()
        .map(i32::try_from)
        .transpose()
        .map_err(|_| bad_uri())?;
    let hash = item["checksum"].as_str();
    if media.chars().count() > 255 || hash.is_some_and(|s| s.chars().count() > 64) {
        return Err(bad_uri());
    }
    let attachment = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dataset_attachments
          (id,dataset_id,uri,name,media_type,size_bytes,sha256,file_id,created_by)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(attachment)
    .bind(id)
    .bind(&uri)
    .bind(&name)
    .bind(media)
    .bind(size)
    .bind(hash)
    .bind(file)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    if let Some(file) = file {
        storage::add_alias(&mut tx, file, &format!("data://{id}/attachments/{attachment}")).await?;
    }
    tx.commit().await?;
    Ok(json!({"id":attachment,"uri":uri,"name":name}))
}
