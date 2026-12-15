//! Browser reads of the selected agent's native Chat attachments. The room
//! locator belongs to Chat. A managed-file grant alone never proves this URI.
use axum::{
    Json,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use caseless::Caseless;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{READ, invalid, unavailable, uri};
use crate::{
    app::{file_share::access, messenger::{self, native_input, native_room}},
    core::{http::{ApiError, AppState}, user::Actor},
};

type Tx = Transaction<'static, Postgres>;

const SAFE: &[u8] = b"!$&'()*+,;=@:";

struct Room {
    id: Uuid,
    connection: i32,
    service: i32,
    locator: String,
}

impl Room {
    fn uri(&self) -> String {
        format!("chat://{}/", uri::encode(&self.locator, SAFE))
    }
}

#[derive(sqlx::FromRow)]
struct Attachment {
    id: Uuid,
    name: String,
    media_type: String,
    size: Option<i64>,
}

impl Attachment {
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

async fn room(
    db: &mut Tx,
    agent: i32,
    locator: &str,
    headers: &HeaderMap,
) -> Result<Room, ApiError> {
    let missing = || unavailable(headers);
    if !native_input::channel_enabled(db).await? {
        return Err(missing());
    }
    let account = native_room::lock_connection(db, agent).await?.ok_or_else(missing)?;
    let local = Uuid::parse_str(locator).ok();
    // A UUID always names a local room. Only non-UUID locators match external IDs.
    let (id, external): (Uuid, String) = sqlx::query_as(
        "SELECT r.id,r.external_id FROM public.messenger_rooms r
         JOIN public.services s ON s.id=$2
         WHERE r.connection_id=$1 AND r.deleted_at IS NULL
           AND CASE WHEN $3::uuid IS NULL THEN r.external_id=$4 ELSE r.id=$3 END
           AND s.messenger_config->>'service'='internal'
           AND nullif(s.mail_config,'null'::jsonb) IS NULL
           AND (nullif(s.file_share_config,'null'::jsonb) IS NULL OR r.external_id=$4)
           AND (SELECT count(*) FROM public.connections c
                WHERE c.agent_id=$5 AND c.service_id=$2 AND c.active)=1
         FOR SHARE OF r",
    )
    .bind(account.connection_id())
    .bind(account.service_id())
    .bind(local)
    .bind(locator)
    .bind(agent)
    .fetch_optional(&mut **db)
    .await?
    .ok_or_else(missing)?;
    if matches!(external.as_str(), "" | "." | "..")
        || external.starts_with("messenger:")
        || external.contains(['/', '\\'])
        || external.chars().any(char::is_control)
        || external.trim() != external
    {
        return Err(missing());
    }
    Ok(Room {
        id,
        connection: account.connection_id(),
        service: account.service_id(),
        locator: external,
    })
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
    let room = room(&mut db, agent, target, headers).await?;
    // Share the same account, pending-output and legacy filename proof as
    // media admission. Stable UUIDs remain usable beyond the history window.
    let sql = format!(
        "WITH requested AS MATERIALIZED (SELECT $2::text AS uri)
         SELECT f.id,stored.name,coalesce(nullif(f.mime_type,''),'application/octet-stream') AS media_type,
                f.size_bytes AS size
         FROM requested source
         CROSS JOIN LATERAL ({}) proof
         JOIN public.messenger_files f ON f.id=proof.file_id AND f.connection_id=$3
         JOIN public.files stored ON stored.id=f.id
         JOIN public.messenger_message_files link ON link.file_id=f.id
         JOIN public.messenger_messages m ON m.id=link.message_id
         WHERE m.messenger_room_id=$4 AND m.connection_id=$3 AND m.deleted_at IS NULL
           AND m.platform='internal' AND (m.service_id=$5 OR m.service_id IS NULL)
           AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
         LIMIT 1 FOR SHARE OF f,stored,link,m",
        messenger::agent_chat_attachment_sql()
    );
    let file = sqlx::query_as::<_, Attachment>(&sql)
        .bind(agent)
        .bind(format!("chat://{}/{}", uri::encode(target, SAFE), uri::encode(key, SAFE)))
        .bind(room.connection)
        .bind(room.id)
        .bind(room.service)
        .fetch_optional(&mut *db)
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
    limit: usize,
) -> Result<(String, Vec<Attachment>, bool), ApiError> {
    let headers = HeaderMap::new();
    let mut db = access::for_agent(state, actor, &headers, agent, READ).await?;
    let path = locator(reference).filter(|path| !path.contains('/')).ok_or_else(|| invalid(&headers))?;
    let room = room(&mut db, agent, &path, &headers).await?;
    let mut files = sqlx::query_as::<_, Attachment>(include_str!("chat/recent.sql"))
        .bind(room.connection)
        .bind(&room.locator)
        .bind(room.id)
        .bind(room.service)
        .bind((limit + 1).clamp(30, 200) as i64)
        .bind((limit + 1) as i64)
        .bind(agent)
        .fetch_all(&mut *db)
        .await?;
    db.commit().await?;
    let more = files.len() > limit;
    files.truncate(limit);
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
    if !(1..=500).contains(&limit) || cursor.is_some_and(|s| !s.is_empty()) {
        return Err(invalid(&HeaderMap::new()));
    }
    let (parent, files, more) = recent(state, actor, agent, reference, limit).await?;
    let entries: Vec<_> = files.iter().map(|file| file.descriptor(&parent)).collect();
    Ok(Json(json!({"uri":parent,"entries":entries,"ancestors":[],"truncated":more,
        "next_cursor":null,"indexing_status":"excluded"})))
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
    if query.is_empty() || query.chars().count() > 500 {
        return Err(invalid(&HeaderMap::new()));
    }
    let offset = cursor.filter(|v| !v.is_empty()).unwrap_or("0")
        .parse::<i64>().map_err(|_| invalid(&HeaderMap::new()))?.max(0) as usize;
    let (parent, files, truncated) = recent(state, actor, agent, reference, 500).await?;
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
        if stored.size > 512 * 1024 * 1024 {
            return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "Resource exceeds the size limit"));
        }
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
mod tests;
