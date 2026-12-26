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

/// Delivery of a sealed file observation only needs the original ownership
/// and access grants. No new content or derivative is requested.
pub(crate) async fn authorize_observation(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    uri: &str,
    page: &Value,
) -> Result<(), InferenceError> {
    if page["uri"] != uri || !allowed(tx, agent, requester, false).await? {
        return Err(DENIED);
    }
    let id = super::file_id(uri).ok_or(DENIED)?;
    super::owned_manifest(tx, agent, id).await
        .map_err(|_| InferenceError::Storage)?.map(drop).ok_or(DENIED)
}

/// Resolve only ownership and storage identity for a previously returned
/// name search or listing. A rename or an insertion does not revoke access.
pub(crate) async fn authorize_listing(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    tool: &str,
    args: &Map<String, Value>,
    page: &Value,
) -> Result<(), InferenceError> {
    if page["uri"] != ROOT || !allowed(tx, agent, requester, false).await? {
        return Err(DENIED);
    }
    let search = tool == "file_search";
    let (limit, cursor) = if search {
        if args.get("uri").and_then(Value::as_str) != Some(ROOT)
            || args.get("mode").and_then(Value::as_str).unwrap_or("name") != "name"
        {
            return Err(DENIED);
        }
        (name_limit(args.get("max_results")),
            args.get("cursor").and_then(Value::as_str).unwrap_or_default().to_owned())
    } else {
        let (uri, op) = nav::parse_arguments(nav::Tool::List, args.clone()).map_err(|_| DENIED)?;
        let nav::Operation::List { limit, cursor } = op else { return Err(DENIED) };
        if tool != "file_list" || uri != ROOT { return Err(DENIED); }
        (limit, cursor)
    };
    crate::app::services::native_capabilities::documentation_accounts(tx, agent, "file_list").await?;
    let after = (!cursor.is_empty()).then(|| Uuid::parse_str(&cursor)).transpose().map_err(|_| DENIED)?;
    let entries = page[if search { "hits" } else { "entries" }].as_array()
        .filter(|v| v.len() <= limit).ok_or(DENIED)?;
    let ids = entries.iter().map(|item| {
        let entry = if search { &item["resource"] } else { item };
        entry["uri"].as_str().and_then(super::file_id).ok_or(DENIED)
    }).collect::<Result<Vec<_>, _>>()?;
    let rows = sqlx::query_as::<_, (Uuid, String)>(concat!(
        "SELECT f.id,f.storage_key ", include_str!("list_scope.sql"),
        " AND f.id=ANY($3) ORDER BY f.id FOR SHARE OF o,f,a"
    )).bind(agent).bind(after).bind(&ids)
        .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
    if rows.len() != ids.len() || rows.iter().any(|(id, key)| *key != storage::file_key(*id)) {
        return Err(DENIED);
    }
    Ok(())
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: Option<i32>,
    tool: &str,
    args: Map<String, Value>,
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
            return listing(tx, agent, limit, &cursor, None).await;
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

fn name_limit(value: Option<&Value>) -> usize {
    value.and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize
}

pub(crate) async fn search_names(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    input: &Value,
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
    let limit = name_limit(input.get("max_results"));
    let cursor = input["cursor"].as_str().unwrap_or_default();
    let page = listing(tx, agent, limit, cursor, Some(query)).await?;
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
    query: Option<&str>,
) -> Result<Value, InferenceError> {
    let after = (!cursor.is_empty())
        .then(|| Uuid::parse_str(cursor))
        .transpose()
        .map_err(|_| INVALID)?;
    let rows = sqlx::query_as::<_, Entry>(concat!(
        "SELECT f.id,f.storage_key,f.name,f.media_type,f.size_bytes,f.sha256 ",
        include_str!("list_scope.sql"),
        " AND ($3::text IS NULL OR strpos(lower(f.name),lower($3))>0)
         ORDER BY f.id LIMIT $4 FOR SHARE OF o,f,a",
    ))
    .bind(agent)
    .bind(after)
    .bind(query)
    .bind(limit as i64 + 1)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let mut more = rows.len() > limit;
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
        let entry = {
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
        if bytes > 40_000 {
            if entries.is_empty() {
                return Err(INVALID);
            }
            more = true;
            break;
        }
        last = Some(row.id.to_string());
        entries.push(entry);
    }
    Ok(nav::listing(ROOT, entries, more, last.filter(|_| more)))
}
