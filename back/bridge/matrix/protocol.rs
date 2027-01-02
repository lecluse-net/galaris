use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub fn encrypted(snapshot: &Value, allowed: &[&str]) -> bool {
    snapshot["rooms"]["join"].as_object().is_some_and(|rooms| {
        rooms.iter().any(|(room, info)| {
            (allowed.is_empty() || allowed.contains(&room.as_str()))
                && info["state"]["events"].as_array().is_some_and(|events| {
                    events
                        .iter()
                        .any(|event| event["type"] == "m.room.encryption")
                })
        })
    })
}

// Match the historical JSON array encoding to reuse the account's existing device.
pub fn device_id(host: &str, server: &str, user: &str) -> String {
    let fields = [host, server, user].map(|s| json!(s).to_string());
    let scope = format!("[{}]", fields.join(", "));
    let ascii = scope
        .chars()
        .map(|c| {
            if c < '\u{7f}' {
                c.to_string()
            } else {
                c.encode_utf16(&mut [0; 2])
                    .iter()
                    .map(|unit| format!("\\u{unit:04x}"))
                    .collect::<String>()
            }
        })
        .collect::<String>();
    format!("GALARIS_{}", hex::encode(Sha256::digest(ascii.as_bytes())))
}

// A media locator names a server and item on the configured homeserver.
// It can never choose where the access token is sent.
pub fn locator(content: &str) -> Option<(&str, &str)> {
    let (server, id) = content.strip_prefix("mxc://")?.split_once('/')?;
    if server.is_empty()
        || id.is_empty()
        || content.contains(['?', '#', '\\', '@', '%'])
        || content.chars().any(|c| c.is_control() || c.is_whitespace())
        || matches!(server, "." | "..")
        || matches!(id, "." | "..")
        || id.contains('/')
    {
        return None;
    }
    Some((server, id))
}
