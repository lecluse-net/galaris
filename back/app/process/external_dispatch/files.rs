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
        if crate::app::agent::lock_active_manager(tx, agent).await?.is_none() {
            return Ok(false);
        }
        let stored = params::stored_value_in(&mut **tx, external_resources::BASE_URL).await?;
        let base = external_resources::download_base(stored.as_deref());
        let mut slots = std::collections::HashSet::new();
        let mut ids = Vec::with_capacity(files.len());
        let mut deadline = DateTime::<Utc>::MAX_UTC;
        for value in files {
            let Ok(file) = Reference::deserialize(value) else {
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
            if value["provider_resource"] == true {
                if file.uri.is_empty() || file_share::managed::file_id(file.uri).is_some() {
                    return Ok(false);
                }
            } else if let Some(id) = file_share::managed::file_id(file.uri) {
                ids.push(id);
            } else {
                return Ok(false);
            }
        }
        // Each slot has a separate capability. The authoritative source
        // checks and descriptor open are shared only within this transaction.
        if ids.is_empty() {
            return Ok(deadline > Utc::now());
        }
        let Some(root) = storage::configured_file_root() else {
            return Ok(false);
        };
        let sources = match file_share::verified_manifests(tx, &root, agent, &ids).await {
            Ok(sources) => sources,
            Err(error) if error.status().is_client_error() => return Ok(false),
            Err(error) => return Err(error),
        };
        // The authorized identity is the managed file, not its mutable display label.
        Ok(ids.iter().all(|id| sources.contains_key(id)) && deadline > Utc::now())
    }
}

/// Resolve only metadata here. Bytes leave through the separately
/// authenticated download route. Refresh the pre-delivery lease while
/// a provider is responding, independently of its progress.
pub(super) async fn describe(
    state: &crate::core::http::AppState,
    job: &mut super::Job,
    attempt: i32,
    files: &mut [Value],
) -> Result<bool, crate::core::http::ApiError> {
    if !files.iter().any(|f| f["provider_resource"] == true) {
        return Ok(true);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (state, job, attempt);
        Ok(false)
    }
    #[cfg(target_os = "linux")]
    {
        use crate::app::{file_share, process::external_admission::external_resources};
        use crate::core::storage;
        let mut tx = state.pool.begin().await?;
        let actor =
            match external_resources::actor(&mut tx, job.run_id, job.launcher_agent_id).await {
                Ok(actor) => actor,
                Err(error) if error.status().is_client_error() => return Ok(false),
                Err(error) => return Err(error),
            };
        tx.commit().await?;
        let mut beat = tokio::time::interval(std::time::Duration::from_secs(10));
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        for file in files.iter_mut().filter(|v| v["provider_resource"] == true) {
            let Some(uri) = file["uri"].as_str().map(str::to_owned) else {
                return Ok(false);
            };
            let mut query = Box::pin(file_share::process_descriptor(
                state,
                Some(&actor),
                job.launcher_agent_id,
                &uri,
            ));
            let info = loop {
                tokio::select! {
                    result = &mut query => match result {
                        Ok(info) => break info,
                        Err(_) => return Ok(false),
                    },
                    _ = beat.tick() => {
                        let stamp = sqlx::query_scalar(
                            "UPDATE public.process_start_jobs j SET locked_at=clock_timestamp()
                             FROM public.process_runs r WHERE r.id=j.run_id AND j.id=$1 AND j.run_id=$2
                               AND j.status='pending' AND j.attempts=$3 AND j.locked_at=$4
                               AND r.status='queued' AND r.deleted_at IS NULL RETURNING j.locked_at"
                        ).bind(job.id).bind(job.run_id).bind(attempt).bind(job.locked_at)
                            .fetch_optional(&state.pool).await?;
                        if stamp.is_none() { return Ok(false); }
                        job.locked_at = stamp;
                    }
                }
            };
            let name = info["name"]
                .as_str()
                .and_then(storage::display_name)
                .unwrap_or_else(|| "attachment".to_owned());
            let media = info["media_type"]
                .as_str()
                .and_then(file_share::managed::usable_media_type)
                .unwrap_or_else(|| external_resources::content_type(&name, ""));
            file["content_type"] = Value::String(media.to_owned());
            file["filename"] = Value::String(name);
            file["size"] = info["size"].as_u64().map(Into::into).unwrap_or(Value::Null);
        }
        Ok(true)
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
