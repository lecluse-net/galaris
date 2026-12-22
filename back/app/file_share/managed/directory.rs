//! Private file reads share the File Sharing grant, URI parser and disk
//! checks with generation. A path or another agent's URI grants no access.
use super::super::{archive_read, documentation_navigation as nav, documentation_read, uploads};
use crate::{
    app::harness::contracts::InferenceError,
    core::{authorize, storage},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

const ROOT: &str = "file://";
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid managed file request.");

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: Option<i32>,
    tool: &str,
    args: Map<String, Value>,
    prior_listing: Option<&Value>,
) -> Result<Value, InferenceError> {
    let requester = requester.ok_or(DENIED)?;
    if !crate::app::agent::lock_managed(tx, agent, requester, false)
        .await
        .map_err(|_| InferenceError::Storage)?
        || !authorize::lock_any(tx, requester, None, &["FILE_ACCESS", "FILE_EDIT"])
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Err(DENIED);
    }
    let (uri, offset, count) = match tool {
        "file_list" => {
            let (uri, op) = nav::parse_arguments(nav::Tool::List, args).map_err(|_| INVALID)?;
            let nav::Operation::List { limit, cursor } = op else {
                return Err(INVALID);
            };
            if uri != ROOT {
                return Err(INVALID);
            }
            return listing(tx, agent, limit, &cursor, prior_listing).await;
        }
        "file_info" => {
            let (uri, _) = nav::parse_arguments(nav::Tool::Info, args).map_err(|_| INVALID)?;
            if uri == ROOT {
                return Ok(nav::collection_descriptor(
                    ROOT,
                    "Private files",
                    "scheme_file",
                    "file",
                    "application/vnd.galaris.collection+json",
                    json!({}),
                ));
            }
            (uri, 0, 0)
        }
        "file_read" => documentation_read::parse_arguments(args).map_err(|_| INVALID)?,
        _ => return Err(INVALID),
    };
    let id = super::file_id(&uri).ok_or(INVALID)?;
    let root = storage::configured_file_root().ok_or(DENIED)?;
    let input = super::open_owned(tx, &root, agent, id)
        .await
        .map_err(|error| match error {
            super::ManagedError::Database(_) => InferenceError::Storage,
            _ => DENIED,
        })?;
    if tool == "file_info" {
        return Ok(uploads::descriptor(
            id,
            &input.name,
            &input.media_type,
            input.size,
            &input.sha256,
            false,
            false,
        ));
    }
    let (text, limit) = archive_read::page_limits(&input.media_type);
    if input.size > limit {
        return Err(InferenceError::InvalidRequest(
            "File exceeds the inline read limit.",
        ));
    }
    let mut bytes = Vec::new();
    input
        .file
        .take(input.size + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if bytes.len() as u64 != input.size || hex::encode(Sha256::digest(&bytes)) != input.sha256 {
        return Err(DENIED);
    }
    archive_read::page(&uri, &input.media_type, &bytes, text, offset, count)
}

#[derive(sqlx::FromRow)]
struct Entry {
    id: Uuid,
    storage_key: String,
    #[sqlx(flatten)]
    file: storage::Manifest,
}

async fn listing(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    limit: usize,
    cursor: &str,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let after = (!cursor.is_empty())
        .then(|| Uuid::parse_str(cursor))
        .transpose()
        .map_err(|_| INVALID)?;
    // A later tool may have created more files in the same Work. Recheck
    // every item actually disclosed without adding new ones to a sealed page.
    let ids = prior
        .map(|page| {
            let entries = page["entries"]
                .as_array()
                .filter(|v| v.len() <= limit)
                .ok_or(DENIED)?;
            entries
                .iter()
                .map(|item| item["uri"].as_str().and_then(super::file_id).ok_or(DENIED))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    let rows = sqlx::query_as::<_, Entry>(
        "SELECT f.id,f.storage_key,f.name,f.media_type,f.size_bytes,f.sha256
         FROM public.file_owners o JOIN public.files f ON f.id=o.file_id
         JOIN public.file_agent_access a ON a.file_id=f.id AND a.agent_id=o.agent_id
         WHERE o.agent_id=$1 AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
           AND ($2::uuid IS NULL OR f.id>$2) AND ($3::uuid[] IS NULL OR f.id=ANY($3))
         ORDER BY f.id LIMIT $4 FOR SHARE OF o,f",
    )
    .bind(agent)
    .bind(after)
    .bind(ids)
    .bind(limit as i64 + 1)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let more = prior.map_or(rows.len() > limit, |page| page["truncated"] == true);
    let next = if more {
        Some(rows.get(limit - 1).ok_or(DENIED)?.id.to_string())
    } else {
        None
    };
    let mut entries = Vec::new();
    for row in rows.into_iter().take(limit) {
        if row.storage_key != storage::file_key(row.id) {
            return Err(DENIED);
        }
        entries.push(uploads::descriptor(
            row.id,
            &row.file.name,
            &row.file.media_type,
            row.file.size_bytes.try_into().map_err(|_| DENIED)?,
            &row.file.sha256,
            false,
            false,
        ));
    }
    let page = nav::listing(ROOT, entries, more, next);
    if prior.is_some_and(|observed| observed != &page) {
        return Err(DENIED);
    }
    Ok(page)
}
