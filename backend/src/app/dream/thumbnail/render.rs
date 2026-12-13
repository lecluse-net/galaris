//! Static print, model and SVG rendering run in the isolated browser service.
//! Web shortcuts use the browser's regular owner-scoped network controls.
use super::{ApiError, Duration, Value, failed, file_share, json, setting, storage};
use crate::app::browser::render_browser as browser;
use base64::{Engine, engine::general_purpose::STANDARD};
use sqlx::PgConnection;
use tokio::time::timeout;

pub(crate) async fn settings(db: &mut PgConnection) -> Result<Value, ApiError> {
    let mut settings = json!({});
    for key in [
        "session_ttl_seconds",
        "max_sessions",
        "content_max_chars",
        "html_max_bytes",
        "screenshot_tile_height",
        "screenshot_max_tiles",
        "screenshot_max_total_bytes",
        "viewport_width",
        "viewport_height",
    ] {
        let name = format!("BROWSER_{}", key.to_ascii_uppercase());
        settings[key] = json!(setting(db, &name).await? as u64);
    }
    Ok(settings)
}

async fn image(data: Vec<u8>, name: &str, media: &str) -> Result<Vec<u8>, ApiError> {
    let size = data.len() as u64;
    let file = tokio::task::spawn_blocking(move || storage::sealed_file(&data))
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())?;
    let source = file_share::ManagedDownload {
        file: tokio::fs::File::from_std(file),
        size,
        name: name.to_owned(),
        media_type: media.to_owned(),
        sha256: String::new(),
    };
    timeout(
        Duration::from_secs(130),
        file_share::render_thumbnail(source),
    )
    .await
    .ok()
    .flatten()
    .ok_or_else(failed)
}

pub(crate) async fn document(html: &str) -> Result<Vec<u8>, ApiError> {
    if html.trim().is_empty() || html.len() > 12 * 1024 * 1024 {
        return Err(failed());
    }
    let pdf = browser(
        "render-pdf",
        json!({"html":html,"first_page_only":true}),
        16 * 1024 * 1024,
    )
    .await?;
    if !pdf.starts_with(b"%PDF-") {
        return Err(failed());
    }
    image(pdf, "first.pdf", "application/pdf").await
}

pub(crate) async fn screenshot(
    settings: Value,
    owner: Value,
    url: Option<&str>,
    content: &[u8],
) -> Result<Vec<u8>, ApiError> {
    let mut request = json!({"owner":owner,"settings":settings,"max_width":settings["viewport_width"],
        "max_height":settings["viewport_height"],"output":"screenshot","image_format":"jpeg"});
    let operation = if let Some(url) = url {
        request["url"] = json!(url);
        "open"
    } else {
        if content.len() as u64 > settings["html_max_bytes"].as_u64().unwrap_or_default() {
            return Err(failed());
        }
        request["html_base64"] = json!(STANDARD.encode(content));
        "render-html"
    };
    let bytes = browser(operation, request, 16 * 1024 * 1024).await?;
    let response: Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
    let session = response["session_id"].as_str().ok_or_else(failed)?;
    if browser("close", json!({"owner":owner,"session_id":session}), 8192)
        .await
        .is_err()
    {
        tracing::warn!("Thumbnail capture session cleanup failed");
    }
    let data = response["parts"][0]["data"].as_str().ok_or_else(failed)?;
    let bytes = STANDARD.decode(data).map_err(|_| failed())?;
    image(bytes, "capture.jpeg", "image/jpeg").await
}

pub(crate) fn target(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(&bytes[..bytes.len().min(16000)]).ok()?;
    text.lines().find_map(|line| {
        let line = line.trim();
        let candidate = if line
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("url="))
        {
            line[4..].trim()
        } else {
            line
        };
        if !candidate.starts_with("https://") {
            return None;
        }
        let parsed = url::Url::parse(candidate).ok()?;
        (parsed.has_host() && parsed.username().is_empty() && parsed.password().is_none())
            .then(|| candidate.to_owned())
    })
}

pub(super) async fn attachment(
    data: Vec<u8>,
    descriptor: &Value,
    settings: Value,
    owner: Value,
) -> Result<(Vec<u8>, Option<String>), ApiError> {
    let name = descriptor["name"].as_str().ok_or_else(failed)?;
    let media = descriptor["media_type"]
        .as_str()
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let suffix = std::path::Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let url = if media == "text/uri-list" || suffix == "url" {
        target(&data)
    } else {
        None
    };
    let rendered =
        if url.is_some() || media == "text/html" || matches!(suffix.as_str(), "htm" | "html") {
            screenshot(settings, owner, url.as_deref(), &data).await?
        } else if media == "image/svg+xml" || suffix == "svg" {
            if data.len() > 5 * 1024 * 1024 {
                return Err(failed());
            }
            let png = browser(
                "render-svg-thumbnail",
                json!({"data":STANDARD.encode(data)}),
                5 * 1024 * 1024,
            )
            .await?;
            image(png, "capture.png", "image/png").await?
        } else if media.starts_with("model/")
            || matches!(
                media.as_str(),
                "application/x-wavefront-obj"
                    | "application/sla"
                    | "application/x-stl"
                    | "application/ply"
                    | "application/x-ply"
            )
            || matches!(suffix.as_str(), "glb" | "gltf" | "obj" | "stl" | "ply")
        {
            if data.len() > 32_000_000 {
                return Err(failed());
            }
            let png = browser(
                "render-model-thumbnail",
                json!({"name":name,"media_type":media,"data":STANDARD.encode(data)}),
                5 * 1024 * 1024,
            )
            .await?;
            image(png, "capture.png", "image/png").await?
        } else {
            image(data, name, &media).await?
        };
    Ok((rendered, url))
}

#[test]
fn shortcuts_never_forward_credentials_or_non_https_targets() {
    assert_eq!(
        target(b"[InternetShortcut]\nURL=https://example.invalid/path").as_deref(),
        Some("https://example.invalid/path")
    );
    assert_eq!(target(b"URL=http://example.invalid/"), None);
    assert_eq!(target(b"URL=https://name:secret@example.invalid/"), None);
}
