use super::*;
use crate::app::{
    agent::directory::{active_team_agent_ids, profile},
    file_share::providers::contact, file_share::round_requests,
    file_share::providers::services::native_capabilities::lock_local_scope,
    file_share::providers::voice,
};

// Delegation is a local setting of the exact native service, never a global
// parameter or a consequence of managing the caller's human account.
async fn owners(tx: &mut Tx, agent: i32, service: &str) -> Result<Option<Vec<i32>>, ApiError> {
    match lock_local_scope(tx, agent, service).await?.as_deref() {
        Some("all") => Ok(None),
        Some("team") => Ok(Some(active_team_agent_ids(tx, agent).await?)),
        _ => Ok(Some(vec![agent])),
    }
}

pub(super) async fn fetch(
    tx: &mut Tx,
    kind: &str,
    agent: i32,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, ApiError> {
    let (skip, fetch) = (sql_count(offset), sql_count(limit));
    let (offset, limit) = (skip as usize, fetch as usize);
    match kind {
        "contact" => match id {
            Some(value) => Ok(contact::resources::read(tx, agent, value.parse().map_err(|_| invalid())?)
                .await?.into_iter().collect()),
            None => contact::resources::list(tx, agent, query, fetch, skip).await,
        },
        "memory" => Ok(crate::app::file_share::providers::memory::browse_files(tx, agent, id, query, offset, limit).await?),
        "work" => Ok(crate::app::file_share::providers::work::browse_files(tx, agent, id, query, offset, limit).await?),
        "goal" | "goal_cycle" => {
            let scope = owners(tx, agent, "goal").await?;
            Ok(crate::app::file_share::providers::goal::resources::browse(
                tx, scope.as_deref(), kind == "goal_cycle", id, query, offset, limit,
            ).await?)
        }
        "topic" => Ok(crate::app::file_share::providers::topic::browse_files(tx, agent, id, query, offset, limit).await?),
        "code" => {
            let id = id.map(str::parse).transpose().map_err(|_| invalid())?;
            Ok(crate::app::file_share::providers::code::resources::directory(
                tx, agent, id, query, skip, fetch,
            ).await?)
        }
        "agent" => Ok(profile::browse(tx, agent, id, query, offset, limit).await?),
        "calendar" => {
            let scope = owners(tx, agent, "calendar").await?;
            Ok(crate::app::file_share::providers::calendar::browse_files(
                tx, scope.as_deref(), id, query, offset, limit,
            ).await?)
        }
        "text" | "voice" => {
            let scope = owners(tx, agent, "service").await?;
            Ok(round_requests::browse_rounds(
                tx, scope.as_deref(), kind == "voice", id, query, offset, limit,
            ).await?)
        }
        _ => Err(missing()),
    }
}

pub(super) async fn content(
    tx: &mut Tx,
    agent: i32,
    reference: &Reference<'_>,
    row: &mut Value,
    descriptor: &mut Value,
) -> Result<Bytes, ApiError> {
    let id = reference.id.ok_or_else(invalid)?;
    let kind = reference.kind;
    match kind {
        "memory" => {
            if let Some(text) = row["content"].take().as_str() {
                return Ok(Bytes::copy_from_slice(text.as_bytes()));
            }
            let bytes = crate::app::file_share::providers::memory::console_file_bytes(
                tx,
                agent,
                id.parse().map_err(|_| invalid())?,
                row["checksum"].as_str().ok_or_else(missing)?,
            )
            .await?;
            return Ok(Bytes::from(bytes));
        }
        "agent" => {
            let target = id.parse::<i32>().map_err(|_| invalid())?;
            if reference.avatar {
                let (mime, ext, bytes) = profile::avatar(tx, agent, target)
                    .await
                    .map_err(|_| missing())?;
                descriptor["uri"] = json!(format!("galaris://agent/{id}/avatar"));
                descriptor["name"] = json!(format!("agent-{id}.{ext}"));
                descriptor["media_type"] = json!(mime);
                descriptor["entry_name"] = json!("avatar");
                return Ok(Bytes::from(bytes));
            }
            let profile = profile::resource(tx, agent, target)
                .await
                .map_err(|_| missing())?;
            *row = serde_json::to_value(profile).map_err(|_| ApiError::internal())?;
        }
        "voice" | "text" => {
            let turn = id.parse().map_err(|_| invalid())?;
            let members = owners(tx, agent, "service").await?;
            let encoded = if kind == "text" {
                round_requests::inspect_round(tx, None, members.as_deref(), turn).await
            } else {
                voice::inspect_turn(tx, None, members.as_deref(), turn).await
            }
            .map_err(|_| missing())?;
            *row = serde_json::from_str(&encoded).map_err(|_| ApiError::internal())?;
            row["medium"] = json!(kind);
            row["resource_uri"] = descriptor["uri"].clone();
        }
        _ => {}
    }
    if kind != "agent"
        && let Some(map) = row.as_object_mut()
    {
        map.retain(|_, v| !v.is_null());
    }
    Ok(Bytes::from(
        serde_json::to_vec_pretty(row).map_err(|_| ApiError::internal())?,
    ))
}
