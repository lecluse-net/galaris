//! Separate Matrix discovery from the independent encryption-only sync snapshot.
use crate::app::messenger::remote::{Account, Reply, json_response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) async fn credentials(account: &Account) -> Option<(String, String)> {
    let mut identity = account.value("user_id")?;
    let url = format!("{}/_matrix/client/v3", account.base);
    let token = if let Some(token) = account.value("token") {
        token
    } else {
        let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
        let device = device_id(&host, &account.base, &identity);
        let login=json_response(account.client.post(format!("{url}/login")).json(&json!({
            "type":"m.login.password","identifier":{"type":"m.id.user","user":identity},
            "password":account.value("password")?,"device_id":device,"initial_device_display_name":"Galaris"
        }))).await?;
        if let Some(user) = login["user_id"].as_str() {
            identity = user.to_owned();
        }
        login["access_token"]
            .as_str()
            .filter(|v| !v.is_empty())?
            .to_owned()
    };
    Some((identity, token))
}

pub(crate) async fn query(account: &Account, query: Option<&str>) -> Option<Reply> {
    let (mut identity, token) = credentials(account).await?;
    let url = format!("{}/_matrix/client/v3", account.base);
    if let Some(term) = query {
        let response = json_response(
            account
                .client
                .post(format!("{url}/user_directory/search"))
                .bearer_auth(token)
                .json(&json!({"search_term":term,"limit":10000})),
        )
        .await?;
        let users = response["results"]
            .as_array()?
            .iter()
            .filter_map(|row| {
                let user = row["user_id"].as_str()?;
                Some((
                    user.to_owned(),
                    row["display_name"].as_str().unwrap_or(user).to_owned(),
                ))
            })
            .collect();
        return Some((identity, String::new(), users));
    }
    let who = json_response(
        account
            .client
            .get(format!("{url}/account/whoami"))
            .bearer_auth(&token),
    )
    .await?;
    identity = who["user_id"]
        .as_str()
        .filter(|v| !v.is_empty())?
        .to_owned();
    let rooms = account.value("allowed_room_ids").unwrap_or_default();
    let allowed: Vec<_> = rooms
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
        .filter(|v| !v.is_empty())
        .collect();
    let exclude = json!({"not_types":["*"]});
    let mut filter = json!({"room":{"state":{"types":["m.room.encryption"]},"timeline":exclude,
        "ephemeral":exclude,"account_data":exclude},"presence":exclude,"account_data":exclude});
    if !allowed.is_empty() {
        filter["room"]["rooms"] = json!(allowed);
    }
    let mut sync = url::Url::parse(&format!("{url}/sync")).ok()?;
    sync.query_pairs_mut()
        .append_pair("timeout", "0")
        .append_pair("set_presence", "offline")
        .append_pair("filter", &filter.to_string());
    let snapshot = json_response(account.client.get(sync).bearer_auth(token)).await?;
    if encrypted(&snapshot, &allowed) {
        return None;
    }
    Some((identity.clone(), identity, vec![]))
}

fn encrypted(snapshot: &Value, allowed: &[&str]) -> bool {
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
fn device_id(host: &str, server: &str, user: &str) -> String {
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

#[test]
fn encrypted_joined_rooms_only_block_their_configured_scope() {
    let snapshot =
        json!({"rooms":{"join":{"!private":{"state":{"events":[{"type":"m.room.encryption"}]}}}}});
    assert!(encrypted(&snapshot, &[]));
    assert!(!encrypted(&snapshot, &["!public"]));
}

// A media locator names a server and item on the configured homeserver.
// It can never choose where the access token is sent.
pub(super) fn locator(content: &str) -> Option<(&str, &str)> {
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

pub(crate) async fn download(account: &Account, content: &str) -> Option<reqwest::Response> {
    let (server, id) = locator(content)?;
    let (_, token) = credentials(account).await?;
    for prefix in [
        "_matrix/client/v1/media/download",
        "_matrix/media/v3/download",
    ] {
        let mut endpoint = url::Url::parse(&format!("{}/{prefix}", account.base)).ok()?;
        endpoint.path_segments_mut().ok()?.extend([server, id]);
        let body = account
            .client
            .get(endpoint)
            .bearer_auth(&token)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .ok()?;
        if !matches!(body.status().as_u16(), 404 | 405) {
            return Some(body);
        }
    }
    None
}

#[test]
fn media_locator_is_not_an_http_target() {
    assert_eq!(
        locator("mxc://matrix.example.invalid:8448/abc"),
        Some(("matrix.example.invalid:8448", "abc"))
    );
    for input in [
        "https://example.invalid/a",
        "mxc://user@host/file",
        "mxc://host/../file",
        "mxc://host/%2f",
        "mxc://host/item?token=1",
    ] {
        assert!(locator(input).is_none());
    }
}
