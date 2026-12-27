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

fn sources(args: &Value) -> Result<Vec<String>, InferenceError> {
    let parse = |value: &Value| {
        value
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or(BAD)
    };
    match &args["attachments"] {
        Value::Null => Ok(vec![]),
        Value::Array(values) => values.iter().map(parse).collect(),
        Value::String(text) if text.trim_start().starts_with('[') => {
            let values: Vec<Value> = serde_json::from_str(text).map_err(|_| BAD)?;
            values.iter().map(parse).collect()
        }
        item => Ok(vec![parse(item)?]),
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
            .is_none_or(|s| s.trim().is_empty() || s.contains('\0'))
    {
        return Err(BAD);
    }
    dimensions(args)?;
    let binding = delegated_binding(tx, key, agent).await.map_err(|_| DENY)?;
    let inputs = sources(args)?;
    let ids: Vec<_> = inputs
        .iter()
        .filter_map(|uri| managed::file_id(uri))
        .collect();
    let records = crate::app::file_share::verified_manifests(tx, &root, agent, &ids)
        .await
        .map_err(|_| DENY)?;
    let mut entries = Vec::with_capacity(inputs.len());
    for uri in inputs {
        if let Some(id) = managed::file_id(&uri) {
            let (_, media, size, hash) = records.get(&id).ok_or(DENY)?;
            entries.push(json!([id, size, hash, media]));
        } else {
            let (id, file) = managed::conversion_source(tx, &root, agent, &uri)
                .await
                .map_err(|_| DENY)?;
            entries.push(json!([id, file.size, file.sha256, file.media_type]));
        }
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
    for uri in sources(args)? {
        let (_, file) = managed::conversion_source(tx, &root, agent, &uri)
            .await
            .map_err(|_| DENY)?;
        let mut bytes = Vec::new();
        file.file
            .take(file.size.saturating_add(1))
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| DENY)?;
        if bytes.len() as u64 != file.size || hex::encode(Sha256::digest(&bytes)) != file.sha256 {
            return Err(DENY);
        }
        images.push(native::Reference::new(bytes, &file.media_type, &file.name).map_err(|_| BAD)?);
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

#[cfg(test)]
#[test]
fn references_keep_order_duplicates_and_json_encoded_lists() {
    let expected = vec!["file://synthetic".to_owned(); 17];
    let direct = json!({"attachments":expected});
    let encoded = json!({"attachments":direct["attachments"].to_string()});
    assert_eq!(sources(&direct).unwrap(), expected);
    assert_eq!(sources(&encoded).unwrap(), expected);
    assert!(sources(&json!({"attachments":[17]})).is_err());
}
