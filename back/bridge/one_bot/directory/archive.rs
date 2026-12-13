//! Attachment reads use the original reverse connection. Only inline bytes
//! from get_file are portable between an adapter and the Rust server.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;

// Leave room for the JSON envelope and base64 expansion in a single frame.
pub(crate) const MAX_FILE_BYTES: u64 = ((transport::MAX_FRAME_BYTES - 4096) / 4 * 3) as u64;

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
    let result=sqlx::query("INSERT INTO messenger_listener_state AS s(connection_id,platform,protocol_cursors,available)
        VALUES($1,'one_bot',jsonb_build_object('one_bot_archive',$2::text),true)
        ON CONFLICT(connection_id) DO UPDATE SET protocol_cursors=s.protocol_cursors||excluded.protocol_cursors
        WHERE NOT s.protocol_cursors ? 'one_bot_archive' OR s.protocol_cursors->>'one_bot_archive'=$2")
        .bind(account.scope.connection_id).bind(&id).execute(&mut **tx).await.ok()?;
    (result.rows_affected() == 1).then_some(id)
}

fn decode(data: &Value, id: &str, limit: u64) -> Option<Vec<u8>> {
    if let Some(remote) = data.get("file_id")
        && identifier(remote).as_deref() != Some(id)
    {
        return None;
    }
    let encoded = data["base64"].as_str()?;
    let encoded = encoded.strip_prefix("base64://").unwrap_or(encoded);
    let limit = limit.min(MAX_FILE_BYTES);
    if encoded.is_empty() || encoded.len() as u64 > limit.div_ceil(3) * 4 {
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
mod tests {
    use super::*;
    #[test]
    fn onebot_file_responses_require_bounded_matching_bytes() {
        let reply = json!({"base64":"YWJj","file_size":"3","file_id":"attachment"});
        assert_eq!(decode(&reply, "attachment", 3).unwrap(), b"abc");
        assert!(decode(&reply, "attachment", 2).is_none());
        assert!(decode(&reply, "other", 3).is_none());
        for malformed in [
            json!({"file":"folder/file","url":"https://example.invalid/item"}),
            json!({"base64":"base64://YWJj","file_size":4}),
            json!({"base64":"!"}),
        ] {
            assert!(decode(&malformed, "attachment", 4).is_none());
        }
    }
}
