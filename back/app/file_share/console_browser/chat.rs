//! Browser reads of the selected agent's native Chat attachments. The room
//! locator belongs to Chat. A managed-file grant alone never proves this URI.
use axum::{
    Json,
    http::HeaderMap,
    response::Response,
};
use caseless::Caseless;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

use super::{READ, invalid, unavailable, uri};
use crate::{
    app::{file_share::access, file_share::providers::messenger::file_browser::{self, Attachment, Room}},
    core::{http::{ApiError, AppState}, user::Actor},
};

type Tx = Transaction<'static, Postgres>;

const SAFE: &[u8] = b"!$&'()*+,;=@:";

trait RoomView {
    fn uri(&self) -> String;
}

impl RoomView for Room {
    fn uri(&self) -> String {
        format!("chat://{}/", uri::encode(&self.locator, SAFE))
    }
}

trait AttachmentView {
    fn descriptor(&self, parent: &str) -> Value;
}

impl AttachmentView for Attachment {
    fn descriptor(&self, parent: &str) -> Value {
        json!({
            "uri":format!("{parent}{}", self.id), "name":self.name, "entry_name":self.id,
            "is_collection":false, "label_code":null, "media_type":self.media_type, "size":self.size,
            "modified_at":null,"revision":null,"lock_version":null,"checksum":null,"etag":null,
            "capabilities":["copy","info","list","read","search","write"],
            "metadata":{}, "indexing_status":"excluded"
        })
    }
}

fn locator(reference: &str) -> Option<String> {
    let path = reference.strip_prefix("chat://")?;
    if path.contains('\\') {
        return None;
    }
    let decoded = uri::relative_path(path)?;
    let value = decoded.strip_prefix("messenger:").unwrap_or(&decoded);
    (!matches!(value, "" | ".") && !value.starts_with('/')).then(|| value.to_owned())
}

async fn resolve(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    headers: &HeaderMap,
    rights: super::MetadataAccess,
) -> Result<(Tx, Room, Attachment), ApiError> {
    let mut db = access::for_agent(state, actor, headers, agent, rights.grants()).await?;
    let path = locator(reference).ok_or_else(|| invalid(headers))?;
    let (target, key) = path.split_once('/').filter(|(_, key)| !key.contains('/'))
        .ok_or_else(|| invalid(headers))?;
    let room = file_browser::room(&mut db, agent, target)
        .await?
        .ok_or_else(|| unavailable(headers))?;
    let uri = format!("chat://{}/{}", uri::encode(target, SAFE), uri::encode(key, SAFE));
    let file = file_browser::attachment(&mut db, agent, &room, &uri)
        .await?
        .ok_or_else(|| unavailable(headers))?;
    Ok((db, room, file))
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    _management: bool,
    rights: super::MetadataAccess,
) -> Result<Json<Value>, ApiError> {
    let (db, room, file) = resolve(state, actor, agent, reference, &HeaderMap::new(), rights).await?;
    db.commit().await?;
    Ok(Json(file.descriptor(&room.uri())))
}

async fn recent(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    offset: usize,
    limit: Option<usize>,
) -> Result<(String, Vec<Attachment>, bool), ApiError> {
    let headers = HeaderMap::new();
    let mut db = access::for_agent(state, actor, &headers, agent, READ).await?;
    let path = locator(reference).filter(|path| !path.contains('/')).ok_or_else(|| invalid(&headers))?;
    let room = file_browser::room(&mut db, agent, &path)
        .await?
        .ok_or_else(|| unavailable(&headers))?;
    let mut files = file_browser::recent(&mut db, agent, &room, offset, limit).await?;
    db.commit().await?;
    let more = limit.is_some_and(|count| files.len() > count);
    if let Some(count) = limit {
        files.truncate(count);
    }
    Ok((room.uri(), files, more))
}

pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    _management: bool,
    limit: usize,
    cursor: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    if limit == 0 {
        return Err(invalid(&HeaderMap::new()));
    }
    let offset = cursor
        .filter(|value| !value.is_empty())
        .unwrap_or("0")
        .parse::<usize>()
        .map_err(|_| invalid(&HeaderMap::new()))?;
    let (parent, files, more) = recent(state, actor, agent, reference, offset, Some(limit)).await?;
    let entries: Vec<_> = files.iter().map(|file| file.descriptor(&parent)).collect();
    Ok(Json(json!({"uri":parent,"entries":entries,"ancestors":[],"truncated":more,
        "next_cursor":more.then(||offset.saturating_add(files.len()).to_string()),"indexing_status":"excluded"})))
}

fn fold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    _management: bool,
    query: &str,
    cursor: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(invalid(&HeaderMap::new()));
    }
    let offset = cursor.filter(|v| !v.is_empty()).unwrap_or("0")
        .parse::<i64>().map_err(|_| invalid(&HeaderMap::new()))?.max(0) as usize;
    let (parent, files, truncated) = recent(state, actor, agent, reference, 0, None).await?;
    let needle = fold(query);
    let mut matched = files.iter().filter(|file| {
        fold(&file.name).contains(&needle) || fold(&format!("{parent}{}", file.id)).contains(&needle)
    }).skip(offset);
    let hits: Vec<_> = matched.by_ref().take(50).map(|file| json!({
        "resource":file.descriptor(&parent),"score":null,"excerpt":"","conflicts":[],
        "retrieval_sources":[],"source_refs":[],"passages":[]
    })).collect();
    let more = matched.next().is_some() || truncated;
    Ok(Json(json!({
        "uri":parent,"query":query,"mode":"name","hits":hits,"truncated":more,
        "next_cursor":more.then(||offset.saturating_add(50).to_string()),"indexing_status":"excluded",
        "evidence_status":null,"retrieval_mode":null,"relevance_status":null,"degraded":false,
        "degradation_reason":null,"ranking_version":null,"candidate_window_exhausted":false,
        "index_coverage":null,"date_filter":null
    })))
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    _management: bool,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let (mut db, _, file) = resolve(state, actor, agent, reference, headers, super::MetadataAccess::Browser).await?;
    #[cfg(target_os = "linux")]
    {
        let root = crate::core::storage::configured_file_root().ok_or_else(|| unavailable(headers))?;
        let mut stored = crate::app::file_share::open_managed_file(&mut db, &root, agent, file.id).await?;
        stored.media_type = file.media_type;
        db.commit().await?;
        crate::app::file_share::downloads::present(stored, headers, preview).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (&mut db, file, preview);
        Err(unavailable(headers))
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/console_browser/chat/mod.rs"]
mod tests;
