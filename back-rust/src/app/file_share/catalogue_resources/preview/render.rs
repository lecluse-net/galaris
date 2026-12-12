//! Runtime-independent thumbnail adapters for a previously authorized snapshot.
use super::{ManagedDownload, downloads};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use tokio::{
    io::AsyncReadExt,
    sync::Semaphore,
    time::{Duration, timeout},
};

const MAX_RASTER: usize = 5 * 1024 * 1024;
static RENDERERS: Semaphore = Semaphore::const_new(2);

enum Format {
    Model,
    Svg,
    Html,
    Local,
}

fn format(name: &str, media: &str) -> Format {
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    if crate::core::http::file_response::source_code(name, media) {
        return Format::Local;
    }
    if matches!(extension.as_str(), "glb" | "gltf" | "obj" | "stl" | "ply")
        || matches!(
            media,
            "model/gltf-binary"
                | "model/gltf+json"
                | "model/obj"
                | "application/x-wavefront-obj"
                | "model/stl"
                | "application/sla"
                | "model/x.stl"
                | "application/x-stl"
                | "model/ply"
                | "application/ply"
                | "application/x-ply"
        )
    {
        return Format::Model;
    }
    if media == "image/svg+xml" || extension == "svg" {
        return Format::Svg;
    }
    if media == "text/html" {
        return Format::Html;
    }
    Format::Local
}

async fn local(source: ManagedDownload) -> Option<Vec<u8>> {
    timeout(
        Duration::from_secs(20),
        downloads::thumbnail::render(source),
    )
    .await
    .ok()
    .flatten()
}

pub(crate) async fn render_thumbnail(source: ManagedDownload) -> Option<Vec<u8>> {
    use crate::app::browser::render_browser;
    let media = source
        .media_type
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    let target = format(&source.name, &media);
    let limit = match target {
        Format::Local => return local(source).await,
        Format::Model => 32_000_000,
        Format::Svg => MAX_RASTER,
        Format::Html => 12 * 1024 * 1024,
    };
    if source.size == 0 || source.size > limit as u64 {
        return None;
    }
    let _slot = RENDERERS.acquire().await.ok()?;
    let mut data = Vec::with_capacity(source.size as usize);
    source
        .file
        .take(source.size + 1)
        .read_to_end(&mut data)
        .await
        .ok()?;
    if data.len() as u64 != source.size {
        return None;
    }
    let (result, name, mime) = match target {
        Format::Local => return None,
        Format::Html => {
            let html = String::from_utf8(data).ok()?;
            let pdf = render_browser(
                "render-pdf",
                json!({"html":html,"first_page_only":true}),
                16 * 1024 * 1024,
            )
            .await
            .ok()?;
            if !pdf.starts_with(b"%PDF-") {
                return None;
            }
            (pdf, "first.pdf", "application/pdf")
        }
        Format::Model | Format::Svg => {
            let (operation, parameters) = if matches!(target, Format::Model) {
                (
                    "render-model-thumbnail",
                    json!({"name":source.name,"media_type":media,"data":STANDARD.encode(data)}),
                )
            } else {
                (
                    "render-svg-thumbnail",
                    json!({"data":STANDARD.encode(data)}),
                )
            };
            let png = render_browser(operation, parameters, MAX_RASTER)
                .await
                .ok()?;
            (png, "capture.png", "image/png")
        }
    };
    let size = result.len() as u64;
    let file = tokio::task::spawn_blocking(move || crate::core::storage::sealed_file(&result))
        .await
        .ok()?
        .ok()?;
    local(ManagedDownload {
        file: tokio::fs::File::from_std(file),
        size,
        name: name.into(),
        media_type: mime.into(),
        sha256: String::new(),
    })
    .await
}

#[test]
fn isolated_renderers_respect_source_code_and_filename_precedence() {
    assert!(matches!(format("source.js", "text/html"), Format::Local));
    assert!(matches!(
        format("scene.GlB", "application/octet-stream"),
        Format::Model
    ));
    assert!(matches!(format("unknown", "model/stl"), Format::Model));
    assert!(matches!(
        format("drawing.Svg", "image/svg+xml"),
        Format::Svg
    ));
    assert!(matches!(format("page.html", "text/html"), Format::Html));
}
