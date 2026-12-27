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
mod tests {
    use super::*;
    #[test]
    fn onebot_file_responses_obey_the_callers_limit_and_match_the_receipt() {
        let large = vec![b'x'; 4 * 1024 * 1024 + 1];
        let reply = json!({"base64":STANDARD.encode(&large),"file_size":large.len()});
        assert_eq!(
            decode(&reply, "attachment", large.len() as u64).unwrap(),
            large
        );
        assert!(decode(&reply, "attachment", large.len() as u64 - 1).is_none());
        assert_eq!(
            decode(&json!({"base64":"","file_size":0}), "empty", 1),
            Some(vec![])
        );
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
