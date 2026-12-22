//! Local export of one immutable, readable image. A Work validates the same
//! source and output again before it can disclose a persisted receipt.
mod image;
use super::{lock_operation_memos, managed, read_operation_memo, store_conversion_memo};
use crate::app::harness::contracts::InferenceError;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::path::Path;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("invalid PDF conversion");
const DENIED: InferenceError = InferenceError::Forbidden;
const MAX: usize = 64_000_000;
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
        .filter(|v| *v <= MAX)
        .ok_or(DENIED)?;
    let mut checksum = [0u8; 32];
    hex::decode_to_slice(memo["checksum"].as_str().ok_or(DENIED)?, &mut checksum)
        .map_err(|_| DENIED)?;
    if receipt["source_uri"] != source
        || receipt["media_type"] != "application/pdf"
        || receipt["page_count"] != 1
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

pub(crate) async fn convert(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    args: &Map<String, Value>,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let source = args.get("source").and_then(Value::as_str).ok_or(INVALID)?;
    let id = managed::file_id(source).ok_or(INVALID)?;
    if args.len() != 2 || args.get("destination").and_then(Value::as_str) != Some("file://") {
        return Err(INVALID);
    }
    let root = crate::core::storage::configured_file_root().ok_or(DENIED)?;
    let input = super::open_managed_file(tx, &root, agent, id)
        .await
        .map_err(|_| DENIED)?;
    if !matches!(
        input.media_type.as_str(),
        "image/png" | "image/jpeg" | "image/webp"
    ) || input.size > MAX as u64
    {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    input
        .file
        .take(input.size + 1)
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
    let permit = RENDER
        .try_acquire()
        .map_err(|_| InferenceError::Unavailable("PDF renderer busy"))?;
    let content = tokio::task::spawn_blocking(move || {
        let _guard = permit;
        image::encode(bytes)
    })
    .await
    .map_err(|_| InferenceError::Storage)??;
    if content.len() > MAX {
        return Err(INVALID);
    }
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
            name: &format!("{stem}.pdf"),
            media_type: "application/pdf",
            content,
        },
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    let receipt = json!({"uri":uri,"source_uri":source,"media_type":"application/pdf","size":size,"page_count":1,"warnings":[]});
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
