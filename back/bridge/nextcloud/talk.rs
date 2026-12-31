//! Room transport. The caller owns authorization, delivery and the transaction.
use super::{Account,history};
use crate::core::http::remote_json as remote;
mod inbox;
mod journal;
pub(crate) use journal::scopes;
pub(crate) use inbox::{archive_matches,bound,synchronize,Receiver,POLL,INTERVAL};
use reqwest::{Method, RequestBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) enum Error {
    Revoked,
    Conflict,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self { Self::Storage(error) }
}
const DENIED: Error = Error::Revoked;

fn request(account: &impl Account, method: Method, path: &str) -> Option<RequestBuilder> {
    Some(
        account
            .client()
            .request(
                method,
                format!("{}/ocs/v2.php/apps/spreed/api/{path}", account.base()),
            )
            .basic_auth(account.value("login")?, Some(account.value("password")?))
            .header("OCS-APIRequest", "true")
            .header("Accept", "application/json"),
    )
}

async fn data(request: RequestBuilder) -> Option<Value> {
    let mut body = remote::json_response(request).await?;
    let ocs = &mut body["ocs"];
    if ocs["meta"]["status"] == "failure"
        || ocs["meta"]["statuscode"].as_u64().is_some_and(|s| s >= 400)
    {
        return None;
    }
    ocs.get_mut("data").map(Value::take)
}

pub(crate) fn valid_token(token: &str) -> bool {
    !matches!(token, "" | "." | "..")
        && !token.trim().is_empty()
        && !token.contains(['/', '\\'])
        && token.chars().count() <= 512
        && !token.chars().any(char::is_control)
}

pub(crate) fn segment(token: &str) -> String {
    url::form_urlencoded::byte_serialize(token.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn group(room: &Value) -> Option<bool> {
    match number(&room["type"])? {
        1 => Some(false),
        2 | 3 => Some(true),
        _ => None,
    }
}

fn joined(members: &Value, bot: &str, group: bool) -> Option<std::collections::HashSet<String>> {
    let mut ids = std::collections::HashSet::new();
    for member in members.as_array()? {
        if !member["actorType"].is_null() && member["actorType"] != "users" {
            if group {
                continue;
            }
            return None;
        }
        let id = member["actorId"]
            .as_str()
            .or_else(|| member["userId"].as_str())?;
        if !id.is_empty() {
            ids.insert(id.to_owned());
        }
    }
    if !ids.remove(bot) || (!group && ids.len() != 1) {
        return None;
    }
    Some(ids)
}

pub(crate) async fn participants(
    account: &impl Account,
    token: &str,
    bot: &str,
    expected_group: bool,
) -> Option<std::collections::HashSet<String>> {
    let path = format!("v4/room/{}", segment(token));
    let room = data(request(account, Method::GET, &path)?).await?;
    if group(&room)? != expected_group
        || room["token"] != token
        || room["isArchived"] == true
        || room["actorId"].as_str().is_some_and(|id| id != bot)
    {
        return None;
    }
    let members = data(request(
        account,
        Method::GET,
        &format!("{path}/participants"),
    )?)
    .await?;
    joined(&members, bot, expected_group)
}

#[cfg(test)]
include!("tests/talk/cases.rs");

pub(crate) fn prepare(account: &impl Account, room: &str, parent: &str, text: &str) -> Option<(RequestBuilder,u64)> {
    let parent = parent.parse::<u64>().ok()?;
    let send = request(account, Method::POST, &format!("v1/chat/{}", segment(room)))?
        .json(&json!({"message":text,"replyTo":parent}));
    Some((send,parent))
}

pub(crate) async fn deliver((send,parent): (RequestBuilder,u64), bot: &str, room: &str) -> Option<u64> {
    data(send).await
        .filter(|v| {
            v["actorId"] == bot
                && v["token"].as_str().is_none_or(|t| t == room)
        })
        .and_then(|v| number(&v["id"]))
        .filter(|&id| id != 0 && id != parent)
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(crate) struct Reply {
    pub remote: String,
    pub parent: String,
    pub text: String,
    pub label: String,
    pub observed: chrono::DateTime<chrono::Utc>,
}

pub(crate) async fn replies(
    account: &impl Account, room: &str, sender: &str, after: u64,
) -> Result<(u64, Vec<Reply>), Error> {
    let rows = page(account, room, Some(after)).await?;
    let mut cursor = after;
    let mut replies = Vec::new();
    for row in &rows {
        let id = number(&row["id"]).ok_or(DENIED)?;
        cursor = cursor.max(id);
        if id <= after || row["actorType"] != "users" || row["actorId"] != sender {
            continue;
        }
        let Some(parent) = number(&row["parent"]["id"]).filter(|&p| p != 0 && p != id) else {
            continue;
        };
        let Some(message) = history::message(row).filter(|m| !m.text.trim().is_empty()) else {
            continue;
        };
        let Some(observed) = chrono::DateTime::from_timestamp(message.timestamp, 0) else {
            continue;
        };
        replies.push(Reply {
            remote: id.to_string(),
            parent: parent.to_string(),
            text: message.text,
            label: message.label,
            observed,
        });
    }
    Ok((cursor, replies))
}

async fn page(
    account: &impl Account,
    token: &str,
    after: Option<u64>,
) -> Result<Vec<Value>, Error> {
    let mut url = request(account, Method::GET, &format!("v1/chat/{}", segment(token)))
        .ok_or(DENIED)?
        .build()
        .map_err(|_| DENIED)?;
    url.url_mut()
        .query_pairs_mut()
        .append_pair("lookIntoFuture", if after.is_some() { "1" } else { "0" })
        .append_pair("timeout", "0")
        .append_pair("setReadMarker", "0")
        .append_pair("limit", "200");
    if let Some(after) = after {
        url.url_mut()
            .query_pairs_mut()
            .append_pair("lastKnownMessageId", &after.to_string());
    }
    *url.timeout_mut() = crate::core::settings::remote_control_timeout(20);
    let response = account.client().execute(url).await.map_err(|_| DENIED)?;
    if matches!(response.status().as_u16(), 204 | 304) {
        return Ok(vec![]);
    }
    let body = remote::response_json(response).await.ok_or(DENIED)?;
    let rows = body["ocs"]["data"]
        .as_array()
        .ok_or(DENIED)?;
    if body["ocs"]["meta"]["status"] == "failure" {
        return Err(DENIED);
    }
    if rows
        .iter()
        .any(|r| number(&r["id"]).is_none() || r["token"].as_str().is_some_and(|s| s != token))
    {
        return Err(DENIED);
    }
    let mut rows = rows.clone();
    rows.sort_by_key(|r| number(&r["id"]));
    Ok(rows)
}

pub(crate) const PROTOCOL: &str = env!("ROOM_PROTOCOL");
pub(crate) const CURSOR: &str = "talk_cursor";
pub(crate) const DEADLINE: &str = "talk_poll_at";
pub(crate) const LABEL: &str = "Nextcloud Talk";
pub(crate) const WORKER: &str = "rust-talk-text";
pub(crate) const OWNER: &str = "rust-talk-delivery";
pub(crate) const AUTHOR: &str = "login";
pub(crate) const UNCONFIRMED: &str = "Talk delivery unconfirmed";
pub(crate) const RECEIPT: &str = "awaiting_nextcloud_talk_receipt";

pub(crate) const SETTINGS: &[(&str,&str,&str)] = &[
    ("base_url", "Base Url", "Nextcloud server URL shared by the Tool"),
];
pub(crate) const PARAMETERS: &[(&str,&str,&str)] = &[
    ("login", "Login", "Nextcloud login for the agent account"),
    ("password", "Password", "Nextcloud password"),
];
