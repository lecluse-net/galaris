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

pub(crate) async fn allowed(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    write: bool,
) -> Result<bool, InferenceError> {
    let rights: &[&str] = if write {
        &["FILE_EDIT"]
    } else {
        &["FILE_ACCESS", "FILE_EDIT"]
    };
    Ok(storage::configured_file_root().is_some()
        && crate::app::agent::lock_managed(tx, agent, requester, false)
            .await
            .map_err(|_| InferenceError::Storage)?
        && authorize::lock_any(tx, requester, None, rights)
            .await
            .map_err(|_| InferenceError::Storage)?)
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: Option<i32>,
    tool: &str,
    args: Map<String, Value>,
    prior_listing: Option<&Value>,
) -> Result<Value, InferenceError> {
    let requester = requester.ok_or(DENIED)?;
    if !allowed(tx, agent, requester, false).await? {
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
            return listing(tx, agent, limit, &cursor, prior_listing, None).await;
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

pub(crate) async fn search_names(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    input: &Value,
    prior: Option<&Value>,
) -> Result<String, InferenceError> {
    if !allowed(tx, agent, requester, false).await? {
        return Err(DENIED);
    }
    if input["mode"].as_str().unwrap_or("name") != "name" {
        return Err(INVALID);
    }
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or(INVALID)?;
    let limit = input["max_results"].as_u64().unwrap_or(20).clamp(1, 100) as usize;
    let cursor = input["cursor"].as_str().unwrap_or_default();
    let previous = prior
        .map(|result| {
            let entries = result["hits"]
                .as_array()
                .ok_or(DENIED)?
                .iter()
                .map(|hit| hit["resource"].clone())
                .collect();
            Ok::<_, InferenceError>(nav::listing(
                ROOT,
                entries,
                result["truncated"] == true,
                result["next_cursor"].as_str().map(str::to_owned),
            ))
        })
        .transpose()?;
    let page = listing(tx, agent, limit, cursor, previous.as_ref(), Some(query)).await?;
    let hits = page["entries"]
        .as_array()
        .ok_or(DENIED)?
        .iter()
        .map(|entry| json!({"resource":entry,"excerpt":""}))
        .collect::<Vec<_>>();
    Ok(json!({"uri":ROOT,"query":query,"mode":"name","hits":hits,
        "truncated":page["truncated"],"next_cursor":page["next_cursor"],
        "retrieval_mode":"lexical","indexing_status":"excluded"})
    .to_string())
}

async fn listing(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    limit: usize,
    cursor: &str,
    prior: Option<&Value>,
    query: Option<&str>,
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
           AND ($5::text IS NULL OR strpos(lower(f.name),lower($5))>0)
         ORDER BY f.id LIMIT $4 FOR SHARE OF o,f",
    )
    .bind(agent)
    .bind(after)
    .bind(ids)
    .bind(limit as i64 + 1)
    .bind(query)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let mut more = prior.map_or(rows.len() > limit, |page| page["truncated"] == true);
    let legacy = prior.is_some_and(|p| p["entries"][0].get("entry_name").is_some());
    use crate::app::{connection::capabilities::State, services::native_capabilities as caps};
    let (service, connection) = caps::documentation_accounts(tx, agent, "file_list")
        .await?
        .primary;
    let grants = caps::tool_policies(
        tx,
        service,
        Some(connection),
        &[
            &caps::FILE_INFO,
            &caps::FILE_READ,
            caps::DocumentRead::Search.tool(),
        ],
    )
    .await?;
    let operations: Vec<_> = ["info", "read", "search"]
        .into_iter()
        .zip(grants)
        .filter_map(|(name, grant)| (grant.effective_state == State::Enabled).then_some(name))
        .collect();
    let mut entries = Vec::new();
    let mut last = None;
    let mut bytes = 0;
    for row in rows.into_iter().take(limit) {
        if row.storage_key != storage::file_key(row.id) {
            return Err(DENIED);
        }
        let size: u64 = row.file.size_bytes.try_into().map_err(|_| DENIED)?;
        let entry = if legacy {
            uploads::descriptor(
                row.id,
                &row.file.name,
                &row.file.media_type,
                size,
                &row.file.sha256,
                false,
                false,
            )
        } else {
            let mut capabilities = operations.clone();
            if row.file.media_type != "text/plain"
                || !(1..=2_000_000).contains(&size)
                || !operations.contains(&"read")
                || !operations.contains(&"info")
            {
                capabilities.retain(|op| *op != "search");
            }
            json!({"uri":format!("{ROOT}{}",row.id),"name":row.file.name,
                "is_collection":false,"media_type":row.file.media_type,"size":size,
                "checksum":row.file.sha256,"revision":null,"etag":null,"capabilities":capabilities})
        };
        // Leave room for the envelope, search wrappers and continuation cursor.
        bytes += entry.to_string().len() + 40;
        if prior.is_none() && bytes > 40_000 {
            if entries.is_empty() {
                return Err(INVALID);
            }
            more = true;
            break;
        }
        last = Some(row.id.to_string());
        entries.push(entry);
    }
    let page = nav::listing(ROOT, entries, more, last.filter(|_| more));
    if prior.is_some_and(|observed| observed != &page) {
        return Err(DENIED);
    }
    Ok(page)
}
