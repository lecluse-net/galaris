//! Resolve a set of exact references from an authorized conversation.
//! Return only immutable identity and type information, never the contents.
use crate::app::{
    file_share::providers::document,
    inference::contracts::InferenceError,
    file_share::tools::FILE_INFO, file_share::providers::services::native_capabilities::{file_delivery_access, require_enabled},
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const STORAGE: InferenceError = InferenceError::Storage;

/// Resolve published uploads and run attachments without opening their bytes.
/// Keep the original opaque URI, including on an input returned as an output.
pub(crate) async fn process_reply_names(
    tx: &mut Tx<'_>,
    room: Uuid,
    run: Uuid,
    agent: i32,
    user: i32,
    uris: &[String],
) -> Result<BTreeMap<String, String>, InferenceError> {
    let mut names = BTreeMap::new();
    if let Some(files) = chat_attachments(tx, room, agent, user, uris).await? {
        for (uri, item) in files {
            if let Some(name) = item["name"].as_str() {
                names.insert(uri, name.to_owned());
            }
        }
    }
    match super::process_directory::reply_names(tx, run, agent, user, uris).await {
        Ok(items) => names.extend(items),
        Err(InferenceError::Forbidden | InferenceError::InvalidRequest(_)) => (),
        Err(error) => return Err(error),
    }
    Ok(names)
}

/// A tool has no interactive role switch. Use the same current default
/// assignment as the other agent-initiated file operations.
pub(crate) async fn chat_attachments(
    tx: &mut Tx<'_>,
    room: Uuid,
    agent: i32,
    user: i32,
    references: &[String],
) -> Result<Option<BTreeMap<String, Value>>, InferenceError> {
    let mut result = BTreeMap::new();
    if references.is_empty() {
        return Ok(Some(result));
    }
    let role: Option<i32> = sqlx::query_scalar(
        "SELECT a.role_id FROM public.assignments a JOIN public.agents g ON g.user_id=a.user_id
         WHERE a.user_id=$1 AND a.is_default AND a.deleted_at IS NULL
           AND g.id=$2 AND g.deleted_at IS NULL FOR SHARE OF a,g",
    )
    .bind(user)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    let Some(role) = role else { return Ok(None) };
    let resolved = super::resolve_chat_files(tx, room, agent, user, role, references).await?;
    let files: Vec<_> = resolved.iter().flatten().map(|(id, _)| *id).collect();
    let metadata: BTreeMap<Uuid, (String, String, String)> = if files.is_empty() {
        BTreeMap::new()
    } else {
        sqlx::query_as::<_, (Uuid, String, String, String)>(
            "SELECT id,name,media_type,sha256 FROM public.files
             WHERE id=ANY($1) AND deleted_at IS NULL AND purged_at IS NULL FOR SHARE",
        )
        .bind(files)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| STORAGE)?
        .into_iter()
        .map(|(id, name, media, digest)| (id, (name, media, digest)))
        .collect()
    };
    for (uri, item) in references.iter().zip(resolved) {
        if let Some((id, _)) = item
            && let Some((name, media, digest)) = metadata.get(&id)
        {
            result.insert(
                uri.clone(),
                json!({"name":name, "media_type":media, "checksum":digest}),
            );
        }
    }
    Ok(Some(result))
}

pub(crate) async fn input_sources(
    tx: &mut Tx<'_>,
    room: Uuid,
    agent: i32,
    user: i32,
    references: BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, InferenceError> {
    let mut external: Vec<_> = references.into_iter().collect();
    let Some(mut result) = chat_attachments(tx, room, agent, user, &external).await? else {
        return Ok(BTreeMap::new());
    };
    // A rename does not change the integrity of a selected source.
    for info in result.values_mut() {
        if let Some(fields) = info.as_object_mut() {
            fields.remove("name");
        }
    }
    external.retain(|uri| !result.contains_key(uri));
    if external.is_empty() {
        return Ok(result);
    }
    let access = async {
        let (service, connection) = file_delivery_access(tx, agent).await?;
        require_enabled(tx, service, connection, &FILE_INFO).await
    }
    .await;
    match access {
        Ok(_) => (),
        Err(InferenceError::Forbidden | InferenceError::InvalidRequest(_)) => return Ok(result),
        Err(error) => return Err(error),
    }
    for uri in external {
        let info = match lookup(tx, agent, user, &uri).await {
            Ok(info) => info,
            Err(InferenceError::Forbidden | InferenceError::InvalidRequest(_)) => continue,
            Err(error) => return Err(error),
        };
        if info["uri"] != uri
            || info["is_collection"] != false
            || !info["capabilities"]
                .as_array()
                .is_some_and(|c| c.iter().any(|op| op == "read"))
            || !info["media_type"].is_string()
            || !info["checksum"].is_string()
        {
            continue;
        }
        result.insert(
            uri,
            json!({
                "media_type":info["media_type"],"checksum":info["checksum"],
                "document_format":info["metadata"]["document_format"],"revision":info["revision"],
            }),
        );
    }
    Ok(result)
}

async fn lookup(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    uri: &str,
) -> Result<Value, InferenceError> {
    if uri.starts_with("document://") || uri.starts_with("data://") {
        return Box::pin(document::work_files::read(
            tx,
            user,
            agent,
            None,
            "file_info",
            json!({"uri":uri,"include_checksum":true}),
            false,
        ))
        .await;
    }
    #[cfg(target_os = "linux")]
    if super::managed::file_id(uri).is_some() {
        return Box::pin(super::managed::read(
            tx,
            agent,
            Some(user),
            "file_info",
            serde_json::Map::from_iter([("uri".into(), json!(uri))]),
        ))
        .await;
    }
    // Unknown references cannot trigger a network request or grant access.
    Err(InferenceError::Forbidden)
}
