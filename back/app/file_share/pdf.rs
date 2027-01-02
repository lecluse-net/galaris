//! Local export of an immutable, readable resource. A Work validates the same
//! source and output again before it can disclose a persisted receipt.
mod image;
mod office;
use super::{lock_operation_memos, managed, read_operation_memo, store_conversion_memo};
use crate::app::inference::contracts::InferenceError;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::path::Path;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("invalid PDF conversion");
const DENIED: InferenceError = InferenceError::Forbidden;
static RENDER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(crate) fn schema() -> Value {
    json!({"type":"object","properties":{"source":{"type":"string"},"destination":{"type":"string"}},"required":["source","destination"],"additionalProperties":false})
}

async fn cached(
    tx: &mut Tx<'_>,
    root: &Path,
    agent: i32,
    key: &str,
    source: &str,
    prior: Option<&Value>,
) -> Result<Option<Value>, InferenceError> {
    let Some(memo) = read_operation_memo(tx, agent, key)
        .await
        .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(None);
    };
    let mut receipt = memo["receipt"].clone();
    let output = receipt["uri"]
        .as_str()
        .and_then(managed::file_id)
        .ok_or(DENIED)?;
    let size = receipt["size"]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or(DENIED)?;
    let mut checksum = [0u8; 32];
    hex::decode_to_slice(memo["checksum"].as_str().ok_or(DENIED)?, &mut checksum)
        .map_err(|_| DENIED)?;
    if receipt["source_uri"] != source
        || receipt["media_type"] != "application/pdf"
        || receipt["page_count"].as_u64().is_none_or(|n| n == 0)
        || !managed::prove_owned(tx, root, agent, output, size, checksum, "application/pdf")
            .await
            .map_err(|_| DENIED)?
    {
        return Err(DENIED);
    }
    if let Some(prior) = prior {
        // JSONB can reorder object keys. Compare the complete contents, but
        // keep the exact tool output bound to the Work's recorded effect.
        let observed: Value =
            serde_json::from_str(prior.as_str().ok_or(DENIED)?).map_err(|_| DENIED)?;
        if observed["reused"] == true {
            receipt["reused"] = json!(true);
        }
        return (observed == receipt)
            .then(|| Some(prior.clone()))
            .ok_or(DENIED);
    }
    receipt["reused"] = json!(true);
    Ok(Some(Value::String(receipt.to_string())))
}

fn printable(name: &str, media: &str, bytes: Vec<u8>) -> Result<String, InferenceError> {
    use crate::core::editorial::fragment::escape_text;
    let extension = Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let media = media
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let text = String::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.contains('\0') {
        return Err(INVALID);
    }
    if media == "text/html" || matches!(extension.as_str(), "html" | "htm") {
        return Ok(text);
    }
    if media == "image/svg+xml" || extension == "svg" {
        use base64::{Engine, engine::general_purpose::STANDARD};
        return Ok(format!(
            r#"<img style="max-width:100%" src="data:image/svg+xml;base64,{}">"#,
            STANDARD.encode(text)
        ));
    }
    if matches!(media.as_str(), "text/markdown" | "text/x-markdown")
        || matches!(extension.as_str(), "md" | "markdown")
    {
        return Ok(crate::app::file_share::providers::document::markdown_for_print(&text));
    }
    Ok(format!(
        "<pre style=\"white-space:pre-wrap;overflow-wrap:anywhere\">{}</pre>",
        escape_text(&text)
    ))
}

pub(crate) async fn office_pdf(
    bytes: &[u8],
    name: &str,
    media: &str,
) -> Result<Option<Vec<u8>>, InferenceError> {
    let Some(extension) = office::format(name, media) else {
        return Ok(None);
    };
    let _slot = RENDER
        .acquire()
        .await
        .map_err(|_| InferenceError::Storage)?;
    office::convert(bytes, extension).await.map(Some)
}

pub(in crate::app::file_share) async fn preview_office(
    file: &mut super::ManagedDownload,
) -> Result<Option<super::ManagedDownload>, InferenceError> {
    use tokio::io::AsyncSeekExt;
    let Some(extension) = office::format(&file.name, &file.media_type) else {
        return Ok(None);
    };
    let _slot = RENDER
        .acquire()
        .await
        .map_err(|_| InferenceError::Storage)?;
    let mut bytes = Vec::new();
    let result = file.file.read_to_end(&mut bytes).await;
    file.file
        .rewind()
        .await
        .map_err(|_| InferenceError::Storage)?;
    result.map_err(|_| InferenceError::Storage)?;
    if bytes.len() as u64 != file.size {
        return Err(INVALID);
    }
    let pdf = office::convert(&bytes, extension).await?;
    let size = pdf.len() as u64;
    let sha256 = hex::encode(Sha256::digest(&pdf));
    let descriptor = tokio::task::spawn_blocking(move || crate::core::storage::sealed_file(&pdf))
        .await
        .map_err(|_| InferenceError::Storage)?
        .map_err(|_| InferenceError::Storage)?;
    Ok(Some(super::ManagedDownload {
        file: tokio::fs::File::from_std(descriptor),
        size,
        name: format!("{}.pdf", file.name),
        media_type: "application/pdf".into(),
        sha256,
    }))
}

async fn render(
    bytes: Vec<u8>,
    name: &str,
    media: &str,
) -> Result<(Vec<u8>, usize), InferenceError> {
    let _permit = RENDER
        .acquire()
        .await
        .map_err(|_| InferenceError::Storage)?;
    let pdf = if bytes.starts_with(b"%PDF-") {
        bytes
    } else if ::image::guess_format(&bytes).is_ok() {
        return image::encode(bytes).await;
    } else if let Some(extension) = office::format(name, media) {
        office::convert(&bytes, extension).await?
    } else {
        let html = printable(name, media, bytes)?;
        crate::app::browser::render_browser(
            "render-pdf",
            json!({"html":html,"first_page_only":false}),
            usize::MAX,
        )
        .await
        .map_err(|_| InferenceError::Unavailable("Document rendering failed"))?
    };
    let pages = super::pdf_reader::page_count(&pdf)
        .await
        .map_err(|_| INVALID)?;
    Ok((pdf, pages as usize))
}

pub(crate) async fn convert(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    args: &Map<String, Value>,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let source = args.get("source").and_then(Value::as_str).ok_or(INVALID)?;
    if args.len() != 2 || args.get("destination").and_then(Value::as_str) != Some("file://") {
        return Err(INVALID);
    }
    let root = crate::core::storage::configured_file_root().ok_or(DENIED)?;
    let (_, input) = managed::conversion_source(tx, &root, agent, source)
        .await
        .map_err(|_| DENIED)?;
    let mut bytes = Vec::new();
    input
        .file
        .take(input.size.saturating_add(1))
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| DENIED)?;
    if bytes.len() as u64 != input.size || hex::encode(Sha256::digest(&bytes)) != input.sha256 {
        return Err(DENIED);
    }
    // Keep the exact Python memo key including its JSON separator spaces.
    let encoded = format!(
        r#"["internal", "{}", "pdf-export/v1", [{}, {}, {}, {}, "file://", null]]"#,
        work.map_or_else(|| "None".into(), |v| v.to_string()),
        json!(source),
        json!(input.sha256),
        json!(input.name),
        json!(input.media_type)
    );
    let key = hex::encode(Sha256::digest(encoded));
    if let Some(result) = cached(tx, &root, agent, &key, source, prior).await? {
        return Ok(result);
    }
    if prior.is_some() {
        return Err(DENIED);
    }
    let (content, page_count) = render(bytes, &input.name, &input.media_type).await?;
    lock_operation_memos(tx, agent)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if let Some(result) = cached(tx, &root, agent, &key, source, None).await? {
        return Ok(result);
    }
    let size = content.len();
    let checksum = hex::encode(Sha256::digest(&content));
    let stem = Path::new(&input.name)
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or(INVALID)?;
    let uri = managed::create(
        tx,
        &root,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id: agent,
            name: &format!("{}.pdf", stem.chars().take(508).collect::<String>()),
            media_type: "application/pdf",
            content,
        },
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    let receipt = json!({"uri":uri,"source_uri":source,"media_type":"application/pdf","size":size,"page_count":page_count,"warnings":[]});
    store_conversion_memo(
        tx,
        agent,
        &key,
        json!({"receipt":receipt,"checksum":checksum}),
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(Value::String(receipt.to_string()))
}
