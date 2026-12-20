//! Model-bound generation and editing with readable inputs and owned outputs.
//! The caller reserves one authorization and verifies its live state again
//! before publishing any provider output.
use super::*;
use crate::app::file_share::managed;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::Transaction;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
const DENY: InferenceError = InferenceError::Forbidden;
const BAD: InferenceError = InferenceError::InvalidRequest("Invalid image parameters");
type Tx<'a> = Transaction<'a, Postgres>;

fn dimensions(args: &Value) -> Result<Option<Pixels>, InferenceError> {
    match (&args["width"], &args["height"]) {
        (Value::Null, Value::Null) => Ok(None),
        (width, height) => {
            let axis = |v: &Value| {
                v.as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|v| *v > 0)
                    .ok_or(BAD)
            };
            Ok(Some(Pixels::new(axis(width)?, axis(height)?)))
        }
    }
}

fn sources(args: &Value) -> Result<Vec<Uuid>, InferenceError> {
    let attachment = |v: &Value| v.as_str().and_then(managed::file_id).ok_or(BAD);
    match &args["attachments"] {
        Value::Null => Ok(vec![]),
        Value::Array(values) if values.len() <= 16 => values.iter().map(attachment).collect(),
        item => Ok(vec![attachment(item)?]),
    }
}
pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &Encryption,
    args: &Value,
) -> Result<Value, InferenceError> {
    let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
    if args["destination"] != "file://"
        || args["prompt"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty() || s.len() > 64_000 || s.contains('\0'))
    {
        return Err(BAD);
    }
    dimensions(args)?;
    let binding = delegated_binding(tx, key, agent).await.map_err(|_| DENY)?;
    let ids = sources(args)?;
    let records = crate::app::file_share::verified_manifests(tx, &root, agent, &ids)
        .await
        .map_err(|_| DENY)?;
    let mut total = 0u64;
    let mut entries = Vec::with_capacity(ids.len());
    // Keep input order and charge repeated attachments against the same limit.
    for id in ids {
        let (_, media, size, hash) = records.get(&id).ok_or(DENY)?;
        if !matches!(
            media.as_str(),
            "image/png" | "image/jpeg" | "image/webp"
        ) || !(1..=32_000_000).contains(size)
        {
            return Err(DENY);
        }
        total += *size;
        if total > 64_000_000 {
            return Err(BAD);
        }
        entries.push(json!([id, size, hash, media]));
    }
    Ok(json!({"eligible":true,"model":binding,"inputs":entries}))
}
pub(crate) async fn prepare(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    args: &Value,
    work: Option<WorkSource>,
) -> Result<Prepared, InferenceError> {
    let prompt = args["prompt"].as_str().ok_or(BAD)?.to_owned();
    let preferred = dimensions(args)?;
    let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
    let mut images = vec![];
    for id in sources(args)? {
        let file = crate::app::file_share::open_managed_file(tx, &root, agent, id)
            .await
            .map_err(|_| DENY)?;
        let mut bytes = Vec::new();
        file.file
            .take(file.size + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| DENY)?;
        if bytes.len() as u64 != file.size || hex::encode(Sha256::digest(&bytes)) != file.sha256 {
            return Err(DENY);
        }
        let source = tokio::task::spawn_blocking(move || native::Source::parse(bytes))
            .await
            .map_err(|_| DENY)?
            .map_err(|_| BAD)?;
        if source.media_type() != file.media_type {
            return Err(DENY);
        }
        images.push(source);
    }
    let job = Job {
        work,
        source: Source::Agent(agent),
        target: agent,
        prompt,
        preferred,
    };
    prepare_in(tx, Some(key), job, images).await.map_err(|e| {
        if matches!(e, Error::Storage) {
            InferenceError::Storage
        } else {
            DENY
        }
    })
}

fn output_id(approval: Uuid) -> Uuid {
    Uuid::new_v5(&approval, b"galaris.image-generate/v1")
}
pub(crate) async fn publish(
    tx: &mut Tx<'_>,
    agent: i32,
    approval: Uuid,
    work: Option<Uuid>,
    image: native::Source,
) -> Result<Value, InferenceError> {
    let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
    let (width, height) = (image.pixels.width, image.pixels.height);
    let name = format!("generated_image.{}", image.extension());
    let media_type = image.media_type();
    let content = image.into_bytes();
    let size = content.len();
    let uri = managed::create(
        tx,
        &root,
        managed::Create {
            id: output_id(approval),
            agent_id: agent,
            name: &name,
            media_type,
            content,
        },
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    let language = crate::app::work::agent_result_language(tx, agent, work)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(Value::String(if language == "fr" {
        format!("Image générée ({width} × {height} pixels, {size} octets) : {uri}")
    } else {
        format!("Image generated ({width} × {height} pixels, {size} bytes): {uri}")
    }))
}
pub(crate) async fn after(
    tx: &mut Tx<'_>,
    agent: i32,
    approval: Uuid,
    current: Value,
) -> Result<Value, InferenceError> {
    let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
    let id = output_id(approval);
    let (size, digest, media_type) = managed::verified_owned(tx, &root, agent, id)
        .await
        .map_err(|_| DENY)?;
    Ok(json!([current, id, size, digest, media_type]))
}
