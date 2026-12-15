//! Search a single managed text file. The grant and immutable source are
//! locked before consulting the derivative and until its publication.
use super::super::open_managed_file;
use crate::{
    app::harness::contracts::InferenceError,
    core::{authorize, storage},
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
pub(super) const NAMESPACE: &str = "file_search.lexical.v1";
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid managed file search.");

fn storage_error(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) struct Manifest {
    pub(crate) name: String,
    pub(crate) media_type: String,
    pub(crate) size: u64,
    pub(crate) sha256: String,
}

pub(crate) fn source_id(uri: &str) -> Option<Uuid> {
    super::file_id(uri).or_else(|| super::super::attachment_ids(uri).map(|(_, file)| file))
}

pub(crate) async fn text_source(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    user: i32,
    uri: &str,
) -> Result<Manifest, InferenceError> {
    if !authorize::lock_any(tx, user, None, &["FILE_ACCESS", "FILE_EDIT"])
        .await
        .map_err(storage_error)?
    {
        return Err(DENIED);
    }
    if let Some((parent, attachment)) = super::super::attachment_ids(uri) {
        let (entry, sha256) =
            crate::app::document::readable_attachment(tx, parent, attachment, agent, user).await?;
        return Ok(Manifest {
            name: entry.name,
            media_type: entry.media_type,
            size: entry.size_bytes,
            sha256,
        });
    }
    let id = super::file_id(uri).ok_or(DENIED)?;
    if sqlx::query_scalar::<_, i32>(
        "SELECT id FROM agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage_error)?
    .is_none()
    {
        return Err(DENIED);
    }
    let root = storage::configured_file_root().ok_or(DENIED)?;
    let file = open_managed_file(tx, &root, agent, id).await.map_err(|_| DENIED)?;
    Ok(Manifest {
        name: file.name,
        media_type: file.media_type,
        size: file.size,
        sha256: file.sha256,
    })
}

pub(crate) async fn search(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    user: i32,
    id: Uuid,
    input: &Value,
) -> Result<String, InferenceError> {
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty() && !q.contains('\0'))
        .ok_or(INVALID)?;
    if !input["cursor"].as_str().unwrap_or_default().is_empty() || input["mode"] == "name" {
        return Err(INVALID);
    }
    let root = storage::configured_file_root().ok_or(DENIED)?;
    let uri = input["uri"].as_str().ok_or(INVALID)?;
    if source_id(uri) != Some(id) {
        return Err(DENIED);
    }
    let manifest = text_source(tx, agent, user, uri).await?;
    if manifest.media_type != "text/plain" || !(1..=2_000_000).contains(&manifest.size) {
        return Err(INVALID);
    }
    let raw = storage::read_immutable_file(tx, &root, id)
        .await
        .map_err(|_| DENIED)?;
    let text = String::from_utf8(raw).map_err(|_| INVALID)?;
    if text.contains('\0') || text.trim().is_empty() {
        return Err(INVALID);
    }
    let cache: Option<Value> = if input["refresh"] == true {
        None
    } else {
        sqlx::query_scalar(
            "SELECT payload FROM file_derivatives WHERE file_id=$1 AND namespace=$2
           AND fingerprint=$3 AND octet_length(payload::text)<6000000",
        )
        .bind(id)
        .bind(NAMESPACE)
        .bind(&manifest.sha256)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage_error)?
    };
    let limit = input["max_results"].as_u64().unwrap_or(5) as usize;
    let (passages, updated) = tokio::task::spawn_blocking({
        let query = query.to_owned();
        move || crate::app::llm::file_passages(&text, &query, cache, limit)
    })
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(payload) = updated {
        sqlx::query("INSERT INTO file_derivatives(id,file_id,namespace,fingerprint,payload)
            VALUES(gen_random_uuid(),$1,$2,$3,$4) ON CONFLICT(file_id,namespace)
            DO UPDATE SET fingerprint=excluded.fingerprint,payload=excluded.payload
            WHERE file_derivatives.fingerprint<>excluded.fingerprint OR file_derivatives.payload<>excluded.payload")
            .bind(id).bind(NAMESPACE).bind(&manifest.sha256).bind(payload).execute(&mut **tx).await.map_err(storage_error)?;
    }
    Ok(render(input, &manifest, passages, false))
}

pub(super) fn render(
    input: &Value,
    manifest: &Manifest,
    passages: Vec<Value>,
    hybrid: bool,
) -> String {
    let query = input["query"].as_str().unwrap_or_default().trim();
    let mut hits = Vec::new();
    if let Some(first) = passages.first() {
        hits.push(json!({"resource":{"uri":input["uri"],"name":manifest.name,"media_type":manifest.media_type,
                "size":manifest.size,"capabilities":["search"]},
            "passages":passages,"excerpt":first["text"],"score":null,
            "conflicts":[],"source_refs":[],"retrieval_sources":if hybrid{json!(["hybrid"])}else{json!(["lexical"])}}));
    }
    let semantic = input["mode"] == "semantic";
    json!({"uri":input["uri"],"query":query,"mode":if semantic{"semantic"}else{"text"},
        "indexing_status":"excluded","hits":hits,"truncated":false,"next_cursor":null,
        "retrieval_mode":if hybrid{"hybrid"}else{"lexical"},"degraded":semantic&&!hybrid,"candidate_window_exhausted":false,
        "index_coverage":{"exhaustive":false},"relevance_status":if hits.is_empty(){"no_sufficient_evidence"}else{"relevant"}}).to_string()
}
