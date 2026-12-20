//! Validate the entire durable file list before contacting n8n. Only the
//! download capability and public file metadata cross the webhook boundary.
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::bridge::n8n;

fn default_kind() -> &'static str {
    "galaris_file_ref"
}

#[derive(Deserialize)]
struct Reference<'a> {
    #[serde(default = "default_kind")]
    kind: &'a str,
    id: &'a str,
    #[serde(alias = "path")]
    uri: &'a str,
    #[serde(default, rename = "runtime")]
    _runtime: &'a str,
    #[serde(default, rename = "work_id")]
    _work_id: Option<Uuid>,
    filename: &'a str,
    content_type: &'a str,
    // Required but nullable in the historical checkpoint.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    size: Option<u64>,
    #[serde(default)]
    description: &'a str,
    slot: Option<&'a str>,
    download_url: &'a str,
    expires_at: DateTime<Utc>,
}

/// Admission is not a lasting grant. Repeat the download checks before
/// discovery and again immediately before sending business metadata.
pub(super) async fn validate(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    run: Uuid,
    files: &[Value],
) -> Result<bool, crate::core::http::ApiError> {
    if files.is_empty() {
        return Ok(true);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (tx, agent, run);
        Ok(false)
    }
    #[cfg(target_os = "linux")]
    {
        use crate::{
            app::{file_share, process::external_admission::external_resources},
            core::{params, storage},
        };
        let Some(root) = storage::configured_file_root() else {
            return Ok(false);
        };
        if crate::app::agent::lock_active_manager(tx, agent).await?.is_none() {
            return Ok(false);
        }
        let stored = params::stored_value_in(&mut **tx, external_resources::BASE_URL).await?;
        let base = external_resources::download_base(stored.as_deref());
        let mut slots = std::collections::HashSet::new();
        let mut ids = Vec::with_capacity(files.len());
        let mut references = Vec::with_capacity(files.len());
        let mut deadline = DateTime::<Utc>::MAX_UTC;
        for value in files {
            let Ok(file) = Reference::deserialize(value) else {
                return Ok(false);
            };
            let Some(id) = file_share::managed::file_id(file.uri) else {
                return Ok(false);
            };
            if file.kind != default_kind()
                || file.expires_at <= Utc::now()
                || file.id.len() != 32
                || !file.id.bytes().all(|c| c.is_ascii_hexdigit())
                || !slots.insert(file.id)
                || file.download_url != format!("{base}/api/processes/runs/{run}/files/{}", file.id)
            {
                return Ok(false);
            }
            deadline = deadline.min(file.expires_at);
            ids.push(id);
            references.push(file);
        }
        // Each slot has a separate capability. The authoritative source
        // checks and descriptor open are shared only within this transaction.
        let sources = match file_share::verified_manifests(tx, &root, agent, &ids).await {
            Ok(sources) => sources,
            Err(error) if error.status().is_client_error() => return Ok(false),
            Err(error) => return Err(error),
        };
        for (file, id) in references.into_iter().zip(ids) {
            let Some((name, media_type, size, _)) = sources.get(&id) else {
                return Ok(false);
            };
            let media = external_resources::content_type(name, media_type);
            if *size > external_resources::MAX_BYTES
                || file.size != Some(*size)
                || storage::display_name(name).as_deref() != Some(file.filename)
                || file.content_type != media
            {
                return Ok(false);
            }
        }
        Ok(deadline > Utc::now())
    }
}

pub(super) fn project(files: &[Value]) -> Option<Vec<n8n::WebhookFile<'_>>> {
    files
        .iter()
        .map(|value| {
            let file = Reference::deserialize(value).ok()?;
            if file.kind != default_kind() {
                return None;
            }
            Some(n8n::WebhookFile {
                id: file.id,
                filename: file.filename,
                content_type: file.content_type,
                size: file.size,
                description: file.description,
                slot: file.slot,
                download_url: file.download_url,
                expires_at: file.expires_at,
            })
        })
        .collect()
}

#[cfg(test)]
#[test]
fn webhook_files_preserve_business_slots_without_leaking_private_bindings() {
    use serde_json::json;

    let mut files = [
        json!({
            "kind":"galaris_file_ref","id":"file-a","uri":"document://synthetic",
            "runtime":"internal","work_id":Uuid::new_v4(),
            "filename":"report.pdf","content_type":"application/pdf","size":12,
            "description":"Report","slot":"attachment",
            "download_url":"https://example.invalid/api/processes/runs/demo/files/file-a",
            "expires_at":"2027-01-02T03:04:05Z"
        }),
        json!({
            "id":"file-b","path":"console://synthetic","filename":"text.txt",
            "content_type":"text/plain","size":null,
            "download_url":"https://example.invalid/api/processes/runs/demo/files/file-b",
            "expires_at":"2027-01-02T03:04:05+00:00"
        }),
    ];
    let wire = serde_json::to_value(project(&files).unwrap()).unwrap();
    assert_eq!(wire[0]["slot"], "attachment");
    assert_eq!(wire[0]["download_url"], files[0]["download_url"]);
    assert_eq!(wire[1]["description"], "");
    for file in wire.as_array().unwrap() {
        for field in ["uri", "path", "runtime", "work_id"] {
            assert!(file.get(field).is_none());
        }
    }
    files[1]["kind"] = json!("unknown");
    assert!(project(&files).is_none());
    files[1]["kind"] = json!("galaris_file_ref");
    files[1].as_object_mut().unwrap().remove("size");
    assert!(project(&files).is_none());
}
