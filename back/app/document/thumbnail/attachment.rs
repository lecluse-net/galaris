use super::*;
use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::io::AsyncReadExt;

#[derive(Deserialize)]
pub(super) struct Options {
    agent_id: Option<i32>,
    #[serde(default, deserialize_with = "super::super::data_lifecycle::query_bool")]
    cached_only: bool,
}

// A full queue is retried by the next poll. Duplicate polls never retain
// extra descriptors, credentials or background tasks.
static PENDING: LazyLock<Mutex<HashSet<(Uuid, Uuid)>>> = LazyLock::new(Mutex::default);
struct Pending(Uuid, Uuid);
impl Pending {
    fn reserve(document: Uuid, attachment: Uuid) -> Option<Self> {
        let mut pending = PENDING.lock().ok()?;
        if pending.len() >= 32 || !pending.insert((document, attachment)) {
            return None;
        }
        Some(Self(document, attachment))
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if let Ok(mut pending) = PENDING.lock() {
            pending.remove(&(self.0, self.1));
        }
    }
}

#[derive(PartialEq)]
struct Identity {
    name: String,
    media: String,
    size: u64,
    digest: String,
    active: Option<bool>,
}

// Unlike the video frame renderer, never upscale a small raster. Honor its
// EXIF orientation before fitting it and preserve the original alpha channel.
pub(in crate::app::document) fn raster(file: impl std::io::Read + std::io::Seek) -> Option<Vec<u8>> {
    use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, imageops::FilterType};
    use std::io::{BufReader, Cursor};
    let mut decoder = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 40_000_000 {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    if width.max(height) > 320 {
        image = image.resize(320, 320, FilterType::Lanczos3);
    }
    let mut output = Cursor::new(Vec::new());
    image
        .into_rgba8()
        .write_to(&mut output, ImageFormat::WebP)
        .ok()?;
    Some(output.into_inner())
}

impl Reader {
    async fn attachment(&self, id: Uuid) -> Result<(Tx, Identity, tokio::fs::File), ApiError> {
        let (mut tx, entry, descriptor, size, digest) = attachment_metadata::locked_open(
            &self.state,
            &self.actor,
            &self.headers,
            self.document,
            id,
            self.agent,
        )
        .await?;
        // Historical attachments remain readable. A render started while the
        // attachment was active cannot undo the deletion of its derivative.
        let active = sqlx::query_scalar(
            "SELECT active FROM public.document_attachments WHERE document_id=$1 AND id=$2",
        )
        .bind(self.document)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let source = Identity {
            name: entry.name,
            media: entry.media_type,
            size,
            digest,
            active,
        };
        Ok((tx, source, tokio::fs::File::from_std(descriptor)))
    }

    async fn render(
        &self,
        source: &Identity,
        file: tokio::fs::File,
        url: Option<&str>,
    ) -> Option<Vec<u8>> {
        let media = source.media.split(';').next()?.trim().to_ascii_lowercase();
        let name = source.name.to_ascii_lowercase();
        if let Some((_, extension @ ("docx" | "ods"))) = name.rsplit_once('.') {
            if source.size > 16 * 1024 * 1024 {
                return None;
            }
            let mut bytes = Vec::new();
            file.take(source.size + 1).read_to_end(&mut bytes).await.ok()?;
            if bytes.len() as u64 != source.size {
                return None;
            }
            let extension = extension.to_owned();
            let preview = tokio::task::spawn_blocking(move || {
                let html = crate::app::document::import::office_preview(&bytes, &extension)?;
                let file = crate::core::storage::sealed_file(html.as_bytes()).ok()?;
                Some(file_share::ManagedDownload {
                    file: tokio::fs::File::from_std(file),
                    name: "excerpt.html".into(),
                    media_type: "text/html".into(),
                    size: html.len() as u64,
                    sha256: String::new(),
                })
            }).await.ok()??;
            return file_share::render_thumbnail(preview).await;
        }
        let html = !file_response::source_code(&name, &media)
            && (media == "text/html" || name.ends_with(".html") || name.ends_with(".htm"));
        if html || url.is_some() {
            let settings = dream::thumbnail_settings(&self.state.pool).await.ok()?;
            let owner = match self.agent {
                Some(agent) => json!({"agent_id":agent}),
                None => json!({"user_id":self.actor.user.id}),
            };
            let mut bytes = Vec::new();
            if url.is_none() {
                if source.size > settings["html_max_bytes"].as_u64()? {
                    return None;
                }
                file.take(source.size + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .ok()?;
                if bytes.len() as u64 != source.size {
                    return None;
                }
            }
            return dream::capture_thumbnail(settings, owner, url, &bytes)
                .await
                .ok();
        }
        if matches!(media.as_str(), "image/png" | "image/jpeg" | "image/webp")
            && !file_response::source_code(&name, &media)
            && !name.ends_with(".svg")
        {
            if source.size > 512 * 1024 * 1024 {
                return None;
            }
            let file = file.into_std().await;
            return tokio::task::spawn_blocking(move || raster(file))
                .await
                .ok()?;
        }
        file_share::render_thumbnail(file_share::ManagedDownload {
            file,
            size: source.size,
            sha256: source.digest.clone(),
            name: source.name.clone(),
            media_type: source.media.clone(),
        })
        .await
    }

    async fn generate(
        &self,
        id: Uuid,
        source: Identity,
        reference: String,
        url: Option<String>,
    ) -> Result<(), ApiError> {
        let key = url.as_deref().unwrap_or(&reference);
        let _generation = cache::generation(key).await;
        let _slot = RENDERERS
            .acquire()
            .await
            .map_err(|_| ApiError::internal())?;
        let (mut tx, current, file) = self.attachment(id).await?;
        self.actor.lock_identity(&mut tx, &self.headers).await?;
        tx.commit().await?;
        if current != source || cache::read(&cache::root(), key).await.is_some() {
            return Ok(());
        }
        let Ok(Some(image)) = tokio::time::timeout(
            Duration::from_secs(130),
            self.render(&source, file, url.as_deref()),
        )
        .await
        else {
            return Ok(());
        };
        let (mut tx, current, _) = self.attachment(id).await?;
        self.actor.lock_identity(&mut tx, &self.headers).await?;
        if source == current {
            cache::write(&cache::root(), key, &image).await;
        }
        tx.commit().await?;
        Ok(())
    }
}

pub(super) async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, id)): Path<(Uuid, Uuid)>,
    options: Result<Query<Options>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(options) = options.map_err(|_| invalid())?;
    let mut reader = Reader {
        state,
        actor,
        headers,
        document,
        agent: options.agent_id,
    };
    let (tx, source, file) = reader.attachment(id).await?;
    tx.commit().await?;
    let reference = format!("document://{document}/attachments/{id}");
    let mut url = None;
    if source
        .media
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("text/uri-list")
        || source.name.to_ascii_lowercase().ends_with(".url")
    {
        let mut bytes = Vec::new();
        if file.take(16_000).read_to_end(&mut bytes).await.is_ok() {
            url = dream::thumbnail_url(&bytes);
        }
    }
    if let Some(data) = cache::read(&cache::root(), url.as_deref().unwrap_or(&reference)).await {
        return Ok(response(data));
    }
    if !options.cached_only
        && let Some(pending) = Pending::reserve(document, id)
    {
        reader.headers.clear();
        tokio::spawn(async move {
            let _reservation = pending;
            tokio::select! {
                _=reader.state.shutdown.cancelled()=>{},
                result=reader.generate(id,source,reference,url)=>{
                    if result.is_err(){tracing::debug!("Document attachment thumbnail unavailable");}
                }
            }
        });
    }
    Err(ApiError::new(StatusCode::NOT_FOUND, "Thumbnail pending"))
}

#[test]
fn thumbnail_polling_coalesces_only_same_parent_and_attachment() {
    let doc = Uuid::new_v4();
    let file = Uuid::new_v4();
    let first = Pending::reserve(doc, file).unwrap();
    assert!(Pending::reserve(doc, file).is_none());
    assert!(Pending::reserve(Uuid::new_v4(), file).is_some());
    drop(first);
    assert!(Pending::reserve(doc, file).is_some());
}
