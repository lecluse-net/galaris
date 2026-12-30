//! Attachment reads use the original reverse connection. Only inline bytes
//! from get_file are portable between an adapter and the Rust server.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;


pub(crate) fn archive_identity(scope: Scope, platform: &str, user: &str) -> String {
    hex::encode(Sha256::digest(
        json!([
            scope.connection_id,
            scope.service_id,
            scope.agent_id,
            platform,
            user
        ])
        .to_string(),
    ))
}

pub(super) async fn pin(tx: &mut Tx<'_>, account: &Binding) -> Option<String> {
    let id = archive_identity(account.scope, &account.platform, &account.user);
    crate::app::messenger::listeners::pin_one_bot(tx, account.scope, &id)
        .await
        .ok()?
        .then_some(id)
}

fn decode(data: &Value, id: &str, limit: u64) -> Option<Vec<u8>> {
    if let Some(remote) = data.get("file_id")
        && identifier(remote).as_deref() != Some(id)
    {
        return None;
    }
    let encoded = data["base64"].as_str()?;
    let encoded = encoded.strip_prefix("base64://").unwrap_or(encoded);
    if encoded.len() as u64 > limit.div_ceil(3).saturating_mul(4) {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    if let Some(size) = data.get("file_size") {
        let size = size.as_u64().or_else(|| size.as_str()?.parse().ok())?;
        if size != bytes.len() as u64 {
            return None;
        }
    }
    Some(bytes)
}

pub(crate) async fn download(
    state: &AppState,
    scope: Scope,
    identity: &str,
    id: &str,
    limit: u64,
) -> Option<(SessionProof, Vec<u8>)> {
    if !messages::valid_file_id(id) {
        return None;
    }
    let account = binding(state, scope).await?;
    if archive_identity(scope, &account.platform, &account.user) != identity {
        return None;
    }
    let socket = Transport::open(state, &account).await?;
    let login = socket.call("get_login_info", None).await?;
    if identifier(&login["user_id"]).as_ref() != Some(&account.user) {
        return None;
    }
    let response = socket.request("get_file", json!({"file_id":id})).await?;
    let bytes = decode(&response, id, limit)?;
    Some((SessionProof { account, socket }, bytes))
}

#[cfg(test)]
#[path = "../tests/directory/archive/mod.rs"]
mod tests;
