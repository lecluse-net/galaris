//! Character-paged profiles and binary avatars. Work and File Sharing
//! admission precede dispatch and are repeated for every receipt verification.
use super::{documentation_navigation as nav, documentation_read};
use crate::app::{agent::directory::profile, inference::contracts::InferenceError};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

const ROOT: &str = "galaris://agent/";
const MEDIA: &str = "application/vnd.galaris.agent+json";
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid agent profile arguments.");

fn descriptor(id: i32, title: &str) -> Value {
    json!({"uri":format!("{ROOT}{id}"),"name":format!("agent-{id}.json"),
        "entry_name":id.to_string(),"is_collection":false,"media_type":MEDIA,
        "indexing_status":"excluded","capabilities":["info","read"],"metadata":{"label":title}})
}

pub(super) fn collection() -> Value {
    nav::collection_descriptor(
        ROOT,
        "Agent profiles",
        "collection_agent",
        "agent",
        "application/vnd.galaris.collection+json",
        json!({}),
    )
}

fn identifier(uri: &str) -> Result<i32, InferenceError> {
    let id = uri.strip_prefix(ROOT).ok_or(INVALID)?;
    id.parse::<i32>()
        .ok()
        .filter(|v| *v > 0 && v.to_string() == id)
        .ok_or(INVALID)
}

pub(super) async fn authorize_observation(
    tx: &mut Transaction<'_, Postgres>, agent: i32, uris: &[&str],
) -> Result<(), InferenceError> {
    let mut profiles = Vec::new();
    let mut avatars = Vec::new();
    for uri in uris.iter().filter(|uri| **uri != ROOT) {
        if let Some(profile) = uri.strip_suffix("/avatar") {
            avatars.push(identifier(profile)?);
        } else {
            profiles.push(identifier(uri)?);
        }
    }
    for (ids, avatar) in [(profiles, false), (avatars, true)] {
        if !ids.is_empty() {
            profile::authorize_observation(tx, agent, &ids, avatar).await?;
        }
    }
    Ok(())
}

pub(super) async fn avatar_bytes(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    uri: &str,
) -> Result<Option<(String, &'static str, Vec<u8>)>, InferenceError> {
    let Some(profile_uri) = uri.strip_suffix("/avatar").filter(|p| p.starts_with(ROOT)) else {
        return Ok(None);
    };
    let id = identifier(profile_uri)?;
    let (media, extension, bytes) = profile::avatar(tx, agent, id).await?;
    Ok(Some((format!("agent-{id}-avatar.{extension}"), media, bytes)))
}

async fn avatar(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    profile_uri: &str,
    include_content: bool,
) -> Result<Value, InferenceError> {
    let uri = format!("{profile_uri}/avatar");
    let (name, media, bytes) = avatar_bytes(tx, agent, &uri).await?.ok_or(INVALID)?;
    let size = bytes.len();
    if include_content {
        return Ok(
            json!({"uri":uri,"encoding":"base64","content":STANDARD.encode(bytes),
            "media_type":media,"start":0,"end":size,"total":size}),
        );
    }
    Ok(
        json!({"uri":uri,"name":name,
        "entry_name":"avatar","is_collection":false,"media_type":media,"size":size,
        "checksum":hex::encode(Sha256::digest(bytes)),"indexing_status":"excluded",
        "capabilities":["info","read"],"metadata":{}}),
    )
}

pub(super) async fn matching(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<(Value, Value)>, InferenceError> {
    Ok(profile::resources(tx, agent, query, offset, limit)
        .await?
        .into_iter()
        .map(|(id, title, job_title)| {
            let item = descriptor(id, &title);
            let summary = json!({
                "id": id, "title": title, "job_title": job_title, "resource_uri": item["uri"]
            });
            (item, summary)
        })
        .collect())
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
) -> Result<Value, InferenceError> {
    if name == "file_read" {
        let (uri, offset, limit) =
            documentation_read::parse_arguments(args).map_err(|_| INVALID)?;
        if let Some(profile) = uri.strip_suffix("/avatar") {
            return avatar(tx, agent, profile, true).await;
        }
        let payload = profile::resource(tx, agent, identifier(&uri)?).await?;
        let source = serde_json::to_string_pretty(&payload).map_err(|_| InferenceError::Storage)?;
        return Ok(nav::json_page(&uri, MEDIA, &source, offset, limit));
    }
    let tool = match name {
        "file_info" => nav::Tool::Info,
        "file_list" => nav::Tool::List,
        _ => return Err(INVALID),
    };
    let (uri, operation) = nav::parse_arguments(tool, args).map_err(|_| INVALID)?;
    match operation {
        nav::Operation::Info if uri == ROOT => Ok(collection()),
        nav::Operation::Info => {
            if let Some(profile) = uri.strip_suffix("/avatar") {
                return avatar(tx, agent, profile, false).await;
            }
            let id = identifier(&uri)?;
            let payload = profile::resource(tx, agent, id).await?;
            let mut item = descriptor(id, &payload.title);
            item["size"] = json!(
                serde_json::to_vec_pretty(&payload)
                    .map_err(|_| InferenceError::Storage)?
                    .len()
            );
            Ok(item)
        }
        nav::Operation::List { limit, cursor } if uri == ROOT => {
            let offset = nav::root_offset(&cursor).map_err(|_| INVALID)?;
            let rows = profile::resources(
                tx,
                agent,
                "",
                i64::try_from(offset).map_err(|_| INVALID)?,
                limit as i64 + 1,
            )
            .await?;
            let more = rows.len() > limit;
            let entries = rows
                .into_iter()
                .take(limit)
                .map(|(id, title, _)| descriptor(id, &title))
                .collect();
            Ok(nav::listing(
                ROOT,
                entries,
                more,
                more.then(|| (offset + limit).to_string()),
            ))
        }
        _ => Err(INVALID),
    }
}
