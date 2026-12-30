use super::*;
use axum::{
    extract::rejection::{JsonRejection, PathRejection, QueryRejection},
    routing::post,
};
#[cfg(test)]
#[path = "../../tests/attachment_metadata/upload/pasted/mod.rs"]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/import-image",
        post(import_image),
    )
}

#[derive(Deserialize)]
struct Request {
    url: String,
}

async fn import_image(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<EditContext>, QueryRejection>,
    #[cfg(test)] provider: Option<axum::Extension<tests::Images>>,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<Json<Entry>, ApiError> {
    let Path(document) = path.map_err(|_| {
        ApiError::path_validation(
            "document_id",
            "uuid_parsing",
            "Input should be a valid UUID",
        )
    })?;
    let Query(scope) = query.map_err(|_| invalid("Invalid agent identity"))?;
    let Json(data) = body.map_err(|_| invalid("Invalid image URL"))?;
    let url = link_url(&data.url)?;
    let destination = Destination {
        state: &state,
        actor: &actor,
        headers: &headers,
        document,
        agent: scope.actor_agent_id,
        pasted: true,
    };
    let (tx, _, disk, limit) = destination.admit().await?;
    tx.commit().await?;
    // The network and decoder hold no locks. The upload pipeline reauthorizes
    // this principal against the latest manifest before publishing any bytes.
    #[cfg(test)]
    let bytes = if let Some(axum::Extension(images)) = provider {
        images.get(&url).await
    } else {
        download(&url, limit).await?
    };
    #[cfg(not(test))]
    let bytes = download(&url, limit).await?;
    if bytes.len() as u64 > limit {
        return Err(too_large(limit));
    }
    let (extension, mime) = match image::guess_format(&bytes) {
        Ok(ImageFormat::Png) => ("png", "image/png"),
        Ok(ImageFormat::Jpeg) => ("jpg", "image/jpeg"),
        Ok(ImageFormat::Gif) => ("gif", "image/gif"),
        Ok(ImageFormat::WebP) => ("webp", "image/webp"),
        Ok(_) => return Err(invalid("Unsupported pasted image format")),
        Err(_) => return Err(invalid("The pasted resource is not a raster image")),
    };
    let mut staged = disk.stage(limit).await.map_err(storage_error)?;
    staged.write(&bytes).await.map_err(storage_error)?;
    let name = format!("pasted-image.{extension}");
    let media_type = media(&name, mime, &bytes[..bytes.len().min(8192)], &mut staged).await?;
    let entry = Entry {
        id: Uuid::new_v4(),
        memory_item_id: None,
        name,
        media_type,
        size_bytes: staged.size(),
        created_at: Utc::now(),
    };
    destination.publish(entry, staged).await
}

async fn download(url: &url::Url, limit: u64) -> Result<Vec<u8>, ApiError> {
    match fetch_web(url, Some(limit)).await {
        Ok((_, _, bytes)) => Ok(bytes),
        Err(error) if error.status() == StatusCode::BAD_GATEWAY => {
            Err(invalid("The pasted image could not be downloaded"))
        }
        Err(error) => Err(error),
    }
}
