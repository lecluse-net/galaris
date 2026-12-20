//! Attachment lists and metadata follow the parent Document's live ACL.

use std::collections::{BTreeMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

use super::{live_acl::{READ as ACCESS, Reader}, source};
pub(super) mod changes;
#[cfg(target_os = "linux")]
pub(super) mod bundle;
#[cfg(target_os = "linux")]
pub(super) mod stored;
#[cfg(target_os = "linux")]
pub(super) mod upload;

pub(super) fn routes() -> Router<AppState> {
    let routes = Router::new().route("/api/documents/{document_id}/attachments", get(list));
    #[cfg(target_os = "linux")]
    let routes = routes.route(
        "/api/documents/{document_id}/attachments/{attachment_id}/info",
        get(info),
    );
    routes
}

#[derive(Clone, Copy, Deserialize)]
struct Context {
    agent_id: Option<i32>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Entry {
    pub(crate) id: Uuid,
    pub(crate) memory_item_id: Option<Uuid>,
    pub(crate) name: String,
    pub(crate) media_type: String,
    pub(crate) size_bytes: u64,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    pub(crate) created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct Manifest {
    protected: bool,
    allowed: bool,
    document_format: String,
    active: Option<Value>,
    retained: Option<Value>,
}

async fn manifest(
    state: &AppState,
    actor: &Actor,
    _headers: &HeaderMap,
    document: Uuid,
    context: Context,
    include_retained: bool,
) -> Result<(Transaction<'static, Postgres>, Manifest), ApiError> {
    if context.agent_id.is_some_and(|id| id < 1) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid agent identity",
        ));
    }
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let reader = Reader::lock(&mut tx, actor).await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Document access denied"))?;
    let global = context.agent_id.is_some() && reader.global;
    if let Some(agent) = context.agent_id {
        source::require_agent(&mut tx, actor, agent, global).await?;
    }
    let manifest: Manifest = sqlx::query_as(concat!(
        include_str!("access.sql"),
        "SELECT a.allowed,a.document_format,d.deletion_protected AS protected,
            CASE WHEN a.allowed THEN d.metadata->'document_attachments' END AS active,
            CASE WHEN a.allowed AND $7 THEN d.metadata->'retained_document_attachments' END AS retained
         FROM access a JOIN public.documents d ON d.id=a.id FOR SHARE OF d"
    ))
    .bind(document)
    .bind(actor.user.id)
    .bind(context.agent_id)
    .bind(false)
    .bind(global)
    .bind(false)
    .bind(include_retained)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    if !manifest.allowed && manifest.document_format == "data" {
        return Err(missing());
    }
    if !manifest.allowed {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Document access denied",
        ));
    }
    Ok((tx, manifest))
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Document attachment not found.")
}

pub(super) fn entries(value: Option<Value>) -> impl Iterator<Item = Entry> {
    match value {
        Some(Value::Array(rows)) => rows,
        _ => vec![],
    }
    .into_iter()
    .filter_map(|row| serde_json::from_value(row).ok())
}

/// A Chat image needs a live parent and a current manifest. Retention for an
/// old revision does not by itself authorize a new attachment.
pub(crate) async fn lock_owned_image(
    db: &mut Transaction<'_, Postgres>,
    document: Uuid,
    attachment: Uuid,
    agent: i32,
    requester: i32,
    role: Option<i32>,
) -> Result<Option<Entry>, sqlx::Error> {
    Ok(lock_owned_image_with_digest(db, document, attachment, agent, requester, role)
        .await?.map(|(entry, _)| entry))
}

pub(crate) async fn lock_owned_image_with_digest(
    db: &mut Transaction<'_, Postgres>,
    document: Uuid,
    attachment: Uuid,
    agent: i32,
    requester: i32,
    role: Option<i32>,
) -> Result<Option<(Entry, String)>, sqlx::Error> {
    Ok(
        lock_owned_files(db, &[(document, attachment)], agent, requester, role)
            .await?
            .pop()
            .flatten()
            .filter(|(entry, _)| matches!(entry.media_type.as_str(), "image/png" | "image/jpeg")),
    )
}

/// A Chat turn can cite the same attachment more than once. Resolve each
/// parent/file pair once and keep an explicit denial at each missing position.
pub(crate) async fn lock_owned_attachments(
    db: &mut Transaction<'_, Postgres>,
    files: &[(Uuid, Uuid)],
    agent: i32,
    requester: i32,
    role: Option<i32>,
) -> Result<Vec<Option<Entry>>, sqlx::Error> {
    Ok(lock_owned_files(db, files, agent, requester, role).await?
        .into_iter().map(|file| file.map(|(entry, _)| entry)).collect())
}

async fn lock_owned_files(
    db: &mut Transaction<'_, Postgres>,
    files: &[(Uuid, Uuid)],
    agent: i32,
    requester: i32,
    role: Option<i32>,
) -> Result<Vec<Option<(Entry, String)>>, sqlx::Error> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    if !authorize::lock_any(db, requester, role, ACCESS).await? {
        return Ok(vec![None; files.len()]);
    }
    let (parents, attachments): (Vec<_>, Vec<_>) = files.iter().copied().unzip();
    let rows = sqlx::query_as::<_, (Uuid, Uuid, Option<Value>, String, i64, String)>(
        "WITH requested AS (
            SELECT DISTINCT parent,file FROM unnest($1::uuid[],$2::uuid[]) r(parent,file)
         )
         SELECT d.id,a.id,d.metadata->'document_attachments',f.media_type,f.size_bytes,f.sha256
         FROM requested r JOIN public.documents d ON d.id=r.parent
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
         JOIN public.document_attachments a ON a.document_id=d.id AND a.id=r.file AND a.active
         JOIN public.file_agent_access rights ON rights.file_id=a.id AND rights.agent_id=$3 AND rights.in_document
         JOIN public.files f ON f.id=a.id AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
         WHERE d.owner_agent_id=$3 AND d.owner_user_id IS NULL AND d.deleted_at IS NULL
           AND d.provider_code='native' AND d.storage_kind='text' AND d.document_format='text'
           AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
           AND f.size_bytes > 0
         ORDER BY d.id,a.id FOR SHARE OF d,s,a,f",
    )
    .bind(parents)
    .bind(attachments)
    .bind(agent)
    .fetch_all(&mut **db)
    .await?;
    let mut verified = BTreeMap::new();
    for (parent, file, manifest, media_type, size, digest) in rows {
        if let Some(entry) = entries(manifest).find(|entry| {
            entry.id == file && entry.media_type == media_type && entry.size_bytes == size as u64
        }) {
            verified.insert((parent, file), (entry, digest));
        }
    }
    Ok(files.iter().map(|key| verified.get(key).cloned()).collect())
}

/// A tool needs both principals on the current text Document. An attachment
/// retained by history or by a different parent cannot satisfy this request.
#[cfg(target_os = "linux")]
pub(crate) async fn readable_attachment(
    db:&mut Transaction<'_,Postgres>,document:Uuid,attachment:Uuid,agent:i32,requester:i32,
)->Result<(Entry,String),crate::app::harness::contracts::InferenceError>{
    use crate::app::harness::contracts::InferenceError;
    super::work_files::require_document_access(db, requester).await?;
    let sql = format!(
        "WITH candidate AS MATERIALIZED (
         SELECT d.id,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,d.read_only,
                s.global_access,s.group_access,false AS orphan_process,
                d.metadata->'document_attachments' AS manifest,f.media_type,f.size_bytes,f.sha256
         FROM public.documents d
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
         JOIN public.document_attachments a ON a.document_id=d.id AND a.id=$4 AND a.active
         JOIN public.file_agent_access rights ON rights.file_id=a.id AND rights.agent_id=$3 AND rights.in_document
         JOIN public.files f ON f.id=a.id AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
         JOIN public.file_user_access human ON human.file_id=a.id AND human.user_id=$2 AND human.in_document
         WHERE d.id=$1 AND d.deleted_at IS NULL AND f.size_bytes>0
           AND d.provider_code='native' AND d.storage_kind='text' AND d.document_format='text'
           AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
           AND f.media_type IN ('text/plain','application/pdf')
         FOR SHARE OF d,s,a,f)
         SELECT manifest,media_type,size_bytes,sha256 FROM candidate
         JOIN LATERAL ({}) acl ON acl.allowed", super::live_acl::work_read_subquery()
    );
    let (manifest,media,size,sha)=sqlx::query_as::<_,(Option<Value>,String,i64,String)>(&sql)
        .bind(document).bind(requester).bind(agent).bind(attachment)
        .fetch_optional(&mut **db).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let entry=entries(manifest).find(|e|e.id==attachment&&e.media_type==media&&e.size_bytes==size as u64)
        .ok_or(InferenceError::Forbidden)?;
    Ok((entry,sha))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(document): Path<Uuid>,
    Query(context): Query<Context>,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let (mut tx, manifest) = manifest(&state, &actor, &headers, document, context, false).await?;
    let result = manifest.visible(&mut tx, document, actor.user.id, context.agent_id).await?;
    tx.commit().await?;
    Ok(Json(result))
}

impl Manifest {
    async fn visible(
        self,
        db: &mut PgConnection,
        document: Uuid,
        requester: i32,
        agent: Option<i32>,
    ) -> Result<Vec<Entry>, ApiError> {
        let user = agent.is_none().then_some(requester);
        let mut result = if self.document_format == "data" {
            let rows: Vec<NativeData> = sqlx::query_as(
                "SELECT a.id,COALESCE(f.name,a.name) AS name,a.media_type,
                        COALESCE(a.size_bytes,0)::bigint AS size_bytes,a.created_at
                 FROM public.dataset_attachments a
                 LEFT JOIN public.files f ON f.id=a.file_id AND f.deleted_at IS NULL
                 WHERE a.dataset_id=$1 AND a.deleted_at IS NULL
                   AND (a.file_id IS NULL OR EXISTS (SELECT FROM public.file_context_access r
                        WHERE r.file_id=a.file_id AND r.in_document AND (r.user_id=$2 OR r.agent_id=$3)))
                 ORDER BY a.created_at,a.id LIMIT 500",
            )
            .bind(document)
            .bind(user)
            .bind(agent)
            .fetch_all(&mut *db)
            .await?;
            rows.into_iter().map(NativeData::entry).collect()
        } else {
            Vec::new()
        };
        let mut common = entries(self.active).collect::<Vec<_>>();
        common.sort_by_key(|row| (row.created_at, row.id));
        let mut pointers = companions(
            db,
            document,
            common.iter().map(|row| row.id).collect(),
            user,
            agent,
        )
        .await?;
        let mut seen: HashSet<_> = result.iter().map(|row| row.id).collect();
        for mut item in common {
            if let Some((pointer, name)) = pointers.remove(&item.id) {
                item.memory_item_id = pointer;
                if let Some(name) = name {
                    item.name = name;
                }
                if seen.insert(item.id) {
                    result.push(item);
                } else if let Some(previous) = result.iter_mut().find(|row| row.id == item.id) {
                    *previous = item;
                }
            }
        }
        Ok(result)
    }
}

#[derive(sqlx::FromRow)]
struct NativeData {
    id: Uuid,
    name: String,
    media_type: String,
    size_bytes: i64,
    created_at: DateTime<Utc>,
}

impl NativeData {
    fn entry(self) -> Entry {
        Entry {
            id: self.id,
            name: self.name,
            media_type: self.media_type,
            created_at: self.created_at,
            size_bytes: u64::try_from(self.size_bytes).unwrap_or_default(),
            memory_item_id: None,
        }
    }
}

async fn companions(
    db: &mut PgConnection,
    document: Uuid,
    ids: Vec<Uuid>,
    user: Option<i32>,
    agent: Option<i32>,
) -> Result<BTreeMap<Uuid, (Option<Uuid>, Option<String>)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows: Vec<(Uuid, Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT a.id,a.memory_item_id,f.name FROM public.document_attachments a
         LEFT JOIN public.files f ON f.id=a.id AND f.deleted_at IS NULL AND f.purged_at IS NULL
         WHERE a.document_id=$1 AND a.id=ANY($2) AND a.active
           AND EXISTS (SELECT FROM public.file_context_access r
                       WHERE r.file_id=a.id AND r.in_document AND (r.user_id=$3 OR r.agent_id=$4))",
    )
    .bind(document)
    .bind(ids)
    .bind(user)
    .bind(agent)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, memory, name)| (id, (memory, name)))
        .collect())
}

#[cfg(target_os = "linux")]
async fn info(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((document, attachment)): Path<(Uuid, Uuid)>,
    Query(context): Query<Context>,
) -> Result<Json<Entry>, ApiError> {
    let (entry, _, _, _) = open(&state, &actor, &headers, document, attachment, context.agent_id).await?;
    Ok(Json(entry))
}

#[cfg(target_os = "linux")]
pub(super) async fn open(
    state: &AppState, actor: &Actor, headers: &HeaderMap, document: Uuid,
    attachment: Uuid, agent_id: Option<i32>,
) -> Result<(Entry, std::fs::File, u64, String), ApiError> {
    let (tx, item, descriptor, size, digest) =
        locked_open(state, actor, headers, document, attachment, agent_id).await?;
    tx.commit().await?;
    Ok((item,descriptor,size,digest))
}

/// Keep the manifest and immutable source pinned through thumbnail publication.
#[cfg(target_os = "linux")]
pub(super) async fn locked_open(
    state: &AppState, actor: &Actor, headers: &HeaderMap, document: Uuid,
    attachment: Uuid, agent_id: Option<i32>,
) -> Result<(Transaction<'static, Postgres>, Entry, std::fs::File, u64, String), ApiError> {
    use crate::core::storage::{DiskError, DiskIdentity, configured_file_root, file_key};
    let context = Context { agent_id };
    let (mut tx, manifest) = manifest(state, actor, headers, document, context, true).await?;
    let native: Option<(Uuid, String, String, i64, DateTime<Utc>, String, String, bool)> =
        if manifest.document_format == "data" {
            sqlx::query_as(
                "SELECT f.id,f.name,a.media_type,f.size_bytes,a.created_at,f.storage_key,f.sha256,
                        EXISTS(SELECT FROM public.file_context_access r WHERE r.file_id=f.id
                               AND r.in_document AND (r.user_id=$3 OR r.agent_id=$4))
                 FROM public.dataset_attachments a JOIN public.files f ON f.id=a.file_id
                 WHERE a.dataset_id=$1 AND a.id=$2 AND a.deleted_at IS NULL
                   AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL FOR SHARE OF a,f",
            )
            .bind(document)
            .bind(attachment)
            .bind(agent_id.is_none().then_some(actor.user.id))
            .bind(agent_id)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };
    let (item, file, size, key, digest) =
        if let Some((file, name, media_type, size, created_at, key, digest, allowed)) = native {
            if !allowed {
                return Err(missing());
            }
            let bytes = u64::try_from(size).map_err(|_| missing())?;
            (
                Entry {
                    id: attachment,
                    name,
                    media_type,
                    size_bytes: bytes,
                    created_at,
                    memory_item_id: None,
                },
                file,
                bytes,
                key,
                digest,
            )
        } else {
            let mut item = entries(manifest.active)
                .chain(entries(manifest.retained))
                .find(|row| row.id == attachment)
                .ok_or_else(missing)?;
            let file = stored::lock(
                &mut tx, document, actor.user.id, agent_id, std::slice::from_ref(&item),
            ).await?.remove(&attachment).ok_or_else(missing)?;
            item.memory_item_id = file.memory_item_id;
            item.name = file.name;
            (
                item,
                attachment,
                u64::try_from(file.size_bytes).map_err(|_| missing())?,
                file.storage_key,
                file.sha256,
            )
        };
    if key != file_key(file) {
        return Err(missing());
    }
    let root = configured_file_root().ok_or_else(missing)?;
    let map_error = |error| match error {
        DiskError::Database(cause) => cause.into(),
        _ => missing(),
    };
    let store = DiskIdentity::select(&mut tx, &root)
        .await
        .map_err(map_error)?;
    let descriptor = store.open_for_stream(file, size).await.map_err(map_error)?;
    Ok((tx,item,descriptor,size,digest))
}
