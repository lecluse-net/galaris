//! Render from a pinned, authorized file descriptor. Provider names are never
//! passed as paths, filter expressions or command-line options.
use super::*;
use crate::app::file_share::pdf_insights;
use crate::app::audio::normalization::codec_command;
use axum::{http::header, response::IntoResponse};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::{io::Cursor, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, sync::Semaphore, time::timeout};

static RENDERERS: Semaphore = Semaphore::const_new(2);
const MAX: u64 = 5 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct Reference {
    agent_id: i32,
    uri: String,
    #[serde(default)]
    management: bool,
}

pub(super) async fn direct(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(q): Query<AgentQuery>,
    Extension(StorageRoot(root)): Extension<StorageRoot>,
) -> Result<Response, ApiError> {
    respond(state, actor, headers, q.agent_id, id, root, false).await
}

pub(super) async fn browser(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(q): Query<Reference>,
    Extension(StorageRoot(root)): Extension<StorageRoot>,
) -> Result<Response, ApiError> {
    if !q.uri.starts_with("file://") {
        return timeout(
            Duration::from_secs(150),
            provider_thumbnail(&state, &actor, &q),
        )
        .await
        .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Resource provider timed out"))?;
    }
    respond(
        state,
        actor,
        headers,
        q.agent_id,
        managed::file_id(&q.uri).ok_or_else(invalid)?,
        root,
        true,
    )
    .await
}

const PREVIEW_LIMIT: usize = 50 * 1024 * 1024;
static MATERIALIZATIONS: Semaphore = Semaphore::const_new(2);

async fn thumbnail(source: ManagedDownload) -> Option<Vec<u8>> {
    let name = source.name.to_ascii_lowercase();
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .unwrap_or_default();
    let media = source
        .media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let seconds = if matches!(
        extension,
        "doc" | "docx" | "odt" | "ods" | "odp" | "ppt" | "pptx" | "xls" | "xlsx" | "rtf"
    ) || media.contains("officedocument")
        || media.contains("opendocument")
        || media.starts_with("application/vnd.ms-")
    {
        130
    } else if matches!(
        extension,
        "html" | "htm" | "svg" | "gltf" | "glb" | "stl" | "obj" | "ply"
    ) || media.starts_with("model/")
        || matches!(media.as_str(), "text/html" | "image/svg+xml")
    {
        60
    } else {
        20
    };
    timeout(
        Duration::from_secs(seconds),
        crate::app::file_share::render_thumbnail(source),
    )
    .await
    .ok()
    .flatten()
}

fn descriptor_version(mut info: Value) -> Value {
    if let Some(fields) = info.as_object_mut() {
        for field in ["metadata", "capabilities", "indexing_status"] {
            fields.remove(field);
        }
    }
    info
}

async fn provider_thumbnail(
    state: &AppState,
    actor: &Actor,
    q: &Reference,
) -> Result<Response, ApiError> {
    use super::super::console_browser::reads;
    resource_thumbnail(
        || reads::describe(state, actor, q.agent_id, &q.uri, q.management),
        reads::load(state, actor, q.agent_id, &q.uri, q.management),
    )
    .await
}

/// The caller supplies live authorization for both metadata reads and for
/// the source itself. No open transaction is retained during rendering.
pub(crate) async fn resource_thumbnail<S>(
    snapshot: impl Fn() -> S,
    load: impl Future<Output = Result<Response, ApiError>>,
) -> Result<Response, ApiError>
where
    S: Future<Output = Result<Value, ApiError>>,
{
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "Thumbnail unavailable");
    let _permit = MATERIALIZATIONS
        .acquire()
        .await
        .map_err(|_| ApiError::internal())?;
    let before = descriptor_version(snapshot().await?);
    let expected = before["size"].as_u64();
    if before["is_collection"] == true || expected.is_some_and(|size| size > PREVIEW_LIMIT as u64) {
        return Err(missing());
    }
    let response = load.await?;
    if response.status() != StatusCode::OK {
        return Err(missing());
    }
    let media_type = before["media_type"]
        .as_str()
        .or_else(|| response.headers().get(header::CONTENT_TYPE)?.to_str().ok())
        .ok_or_else(missing)?
        .to_owned();
    let name = before["name"].as_str().unwrap_or("file").to_owned();
    let bytes = axum::body::to_bytes(response.into_body(), PREVIEW_LIMIT)
        .await
        .map_err(|_| missing())?;
    let size = bytes.len() as u64;
    if expected.is_some_and(|original| original != size) {
        return Err(missing());
    }
    let (file, sha256) = tokio::task::spawn_blocking(move || {
        use sha2::{Digest, Sha256};
        let digest = hex::encode(Sha256::digest(&bytes));
        crate::core::storage::sealed_file(&bytes).map(|file| (file, digest))
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|_| missing())?;
    let source = ManagedDownload {
        file: tokio::fs::File::from_std(file),
        media_type,
        name,
        size,
        sha256,
    };
    let image = thumbnail(source).await.ok_or_else(missing)?;
    if descriptor_version(snapshot().await?) != before {
        return Err(missing());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "image/webp"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        image,
    )
        .into_response())
}

async fn respond(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    agent: i32,
    id: Uuid,
    root: Option<PathBuf>,
    browser: bool,
) -> Result<Response, ApiError> {
    let source = resolve(&state, &actor, &headers, agent, id, root).await?;
    if browser && source.size > PREVIEW_LIMIT as u64 {
        return Err(unavailable(&headers));
    }
    let digest = source.sha256.clone();
    let cached = if pdf_insights::is_pdf(&source.media_type) {
        pdf_insights::thumbnail(&state.pool, id, &digest).await?
    } else {
        None
    };
    let data = match cached {
        Some(image) => image,
        None => thumbnail(source).await.ok_or_else(|| unavailable(&headers))?,
    };
    let mut db = access::for_agent(&state, &actor, &headers, agent, READ).await?;
    if record(&mut db, agent, id).await?.sha256 != digest {
        return Err(unavailable(&headers));
    }
    db.commit().await?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/webp"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        data,
    )
        .into_response())
}

pub(crate) async fn render(source: ManagedDownload) -> Option<Vec<u8>> {
    let permit = RENDERERS.acquire().await.ok()?;
    let media = source
        .media_type
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    let text = file_response::source_code(&source.name, &media)
        || media.starts_with("text/")
        || matches!(
            media.as_str(),
            "application/json" | "application/xml" | "application/javascript"
        );
    let mut file = source.file.into_std().await;
    let pdf = media == "application/pdf" || source.name.to_ascii_lowercase().ends_with(".pdf");
    if text {
        file = tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut data = Vec::new();
            file.take(8192).read_to_end(&mut data).ok()?;
            crate::core::storage::sealed_file(&text_page(&String::from_utf8_lossy(&data))).ok()
        })
        .await
        .ok()??;
    } else if source.size > 512 * 1024 * 1024 {
        return None;
    }
    let (exe, args): (&str, &[&str]) = if pdf || text {
        (
            "/usr/bin/pdftoppm",
            &[
                "-f",
                "1",
                "-l",
                "1",
                "-scale-to",
                "320",
                "-singlefile",
                "-png",
                "/proc/self/fd/0",
            ],
        )
    } else if media.starts_with("video/") || media.starts_with("image/") {
        (
            "/usr/bin/ffmpeg",
            &[
                "-nostdin",
                "-v",
                "error",
                "-max_alloc",
                "64000000",
                "-threads",
                "1",
                "-protocol_whitelist",
                "fd",
                "-i",
                "fd:",
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-dn",
                "-frames:v",
                "1",
                "-vf",
                "scale=320:320:force_original_aspect_ratio=decrease",
                "-threads",
                "1",
                "-c:v",
                "png",
                "-f",
                "image2pipe",
                "pipe:1",
            ],
        )
    } else {
        return None;
    };
    let mut child = codec_command(exe)
        .args(args)
        .stdin(file)
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut data = Vec::new();
    child
        .stdout
        .take()?
        .take(MAX + 1)
        .read_to_end(&mut data)
        .await
        .ok()?;
    if data.len() as u64 > MAX || !child.wait().await.ok()?.success() {
        return None;
    }
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        webp(data)
    })
    .await
    .ok()?
}

fn webp(bytes: Vec<u8>) -> Option<Vec<u8>> {
    let decoder = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png)
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w.max(h) > 320 {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::WebP).ok()?;
    (out.position() <= MAX).then(|| out.into_inner())
}

// Courier on one small page. Hexadecimal text operands keep user input
// separate from PDF syntax, even for source files containing PDF markup.
fn text_page(text: &str) -> Vec<u8> {
    use std::fmt::Write;
    let mut stream = "BT /F 10 Tf 12 TL 14 460 Td\n".to_string();
    for line in text.lines().take(37) {
        let row: Vec<u8> = line
            .chars()
            .take(56)
            .map(|c| {
                if c.is_ascii_graphic() {
                    c as u8
                } else if c.is_whitespace() {
                    b' '
                } else {
                    b'?'
                }
            })
            .collect();
        let _ = writeln!(stream, "<{}> Tj T*", hex::encode(row));
    }
    stream.push_str("ET\n");
    let objects=[
 "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
 "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
 "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 364 480] /Resources << /Font << /F 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
 "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_owned(),
 format!("<< /Length {} >>\nstream\n{stream}endstream",stream.len())];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        let _ = writeln!(xref, "{:010} 00000 n ", pdf.len());
        let _ = writeln!(pdf, "{} 0 obj\n{}\nendobj", i + 1, obj);
    }
    let pos = pdf.len();
    let _ = writeln!(
        pdf,
        "{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{pos}\n%%EOF"
    );
    pdf.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn derivative_must_be_a_bounded_webp() {
        for width in [320, 321] {
            let mut data = Cursor::new(Vec::new());
            DynamicImage::new_rgba8(width, 20)
                .write_to(&mut data, ImageFormat::Png)
                .unwrap();
            let output = webp(data.into_inner());
            if width == 320 {
                let image =
                    image::load_from_memory_with_format(&output.unwrap(), ImageFormat::WebP)
                        .unwrap();
                assert_eq!((image.width(), image.height()), (320, 20));
            } else {
                assert!(output.is_none())
            }
        }
        assert!(webp(b"not an image".to_vec()).is_none());
    }
}
