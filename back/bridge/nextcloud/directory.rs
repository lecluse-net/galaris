//! OCS Sharees discovery and Talk room checks use the same Talk account.
use crate::app::messenger::remote::{Account, Reply, json_response};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

async fn request(account: &Account, query: Option<&str>) -> Option<(String, Value)> {
    let login = account.value("login")?;
    let password = account.value("password")?;
    let url = format!("{}/ocs/v2.php/apps", account.base);
    let request = if let Some(term) = query {
        let mut users = url::Url::parse(&format!("{url}/files_sharing/api/v1/sharees")).ok()?;
        users
            .query_pairs_mut()
            .append_pair("search", term)
            .append_pair("itemType", "file")
            .append_pair("format", "json");
        account.client.get(users)
    } else {
        account.client.get(format!("{url}/spreed/api/v4/room"))
    };
    let mut response = json_response(
        request
            .basic_auth(&login, Some(password))
            .header("OCS-APIRequest", "true")
            .header("Accept", "application/json"),
    )
    .await?;
    let ocs = &response["ocs"];
    if ocs["meta"]["status"] == "failure"
        || ocs["meta"]["statuscode"].as_u64().is_some_and(|n| n >= 400)
    {
        return None;
    }
    let data = response
        .pointer_mut("/ocs/data")
        .map(Value::take)
        .unwrap_or_default();
    Some((login, data))
}

pub(crate) async fn query(account: &Account, query: Option<&str>) -> Option<Reply> {
    let (login, data) = request(account, query).await?;
    if query.is_some() {
        Some((login, String::new(), sharees(&data)))
    } else {
        Some((
            login,
            format!("{} room(s) visible", data.as_array()?.len()),
            vec![],
        ))
    }
}

/// One Talk snapshot per account. Never expose tokens of unrelated rooms.
pub(crate) async fn unread_counts(
    account: &Account,
    requested: &HashSet<&str>,
) -> Option<HashMap<String, i64>> {
    let (_, data) = request(account, None).await?;
    Some(counts(data.as_array()?, requested))
}

fn counts(rooms: &[Value], requested: &HashSet<&str>) -> HashMap<String, i64> {
    let mut result = HashMap::new();
    for row in rooms {
        let token = match &row["token"] {
            Value::String(token) => token.clone(),
            Value::Number(token) => token.to_string(),
            _ => continue,
        };
        if !requested.contains(token.as_str()) {
            continue;
        }
        let count = match &row["unreadMessages"] {
            Value::Number(n) => n
                .as_i64()
                .unwrap_or_else(|| n.as_f64().unwrap_or_default() as i64),
            Value::String(s) => s.trim().parse::<i64>().unwrap_or_default(),
            Value::Bool(b) => i64::from(*b),
            _ => 0,
        };
        result.insert(token, count.max(0));
    }
    result
}

#[test]
fn talk_unread_counts_are_limited_to_requested_tokens_and_nonnegative() {
    let rooms = serde_json::json!([
        {"token":"one","unreadMessages":4},
        {"token":"two","unreadMessages":" 2 "},
        {"token":"three","unreadMessages":-1},
        {"token":"four","unreadMessages":"invalid"},
        {"token":"other","unreadMessages":99},
    ]);
    let requested = HashSet::from(["one", "two", "three", "four", "missing"]);
    assert_eq!(
        counts(rooms.as_array().unwrap(), &requested),
        HashMap::from([
            ("one".into(), 4),
            ("two".into(), 2),
            ("three".into(), 0),
            ("four".into(), 0)
        ])
    );
}
fn sharees(data: &Value) -> Vec<(String, String)> {
    [&data["exact"]["users"], &data["users"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|row| {
            let id = row["value"]["shareWith"].as_str()?;
            Some((
                id.to_owned(),
                row["label"].as_str().unwrap_or(id).to_owned(),
            ))
        })
        .collect()
}

#[test]
fn talk_directory_combines_exact_and_partial_users_only() {
    let data = serde_json::json!({"exact":{"users":[{"value":{"shareWith":"a"},"label":"A"}]},
        "groups":[{"value":{"shareWith":"group"}}],"users":[{"value":{"shareWith":"b"}}]});
    assert_eq!(
        sharees(&data),
        vec![
            ("a".to_owned(), "A".to_owned()),
            ("b".to_owned(), "b".to_owned())
        ]
    );
}

use crate::bridge::file_locator::decode;
use url::Url;

// Match the stable ID inside the receiving user's Talk folder. A DAV href is
// untrusted: the configured origin and user prefix must remain unchanged.
fn talk_item(folder: &Url, xml: &[u8], id: &str) -> Option<Url> {
    use roxmltree::{Document, ParsingOptions};
    let doc = Document::parse_with_options(
        std::str::from_utf8(xml).ok()?,
        ParsingOptions {
            allow_dtd: false,
            ..Default::default()
        },
    )
    .ok()?;
    for row in doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name(("DAV:", "response")))
    {
        if !row.descendants().any(|n| {
            n.has_tag_name(("http://owncloud.org/ns", "fileid"))
                && n.text().map(str::trim) == Some(id)
        }) {
            continue;
        }
        let href = row
            .children()
            .find(|n| n.has_tag_name(("DAV:", "href")))?
            .text()?;
        if href.starts_with("//")
            || href.contains(['?', '#', '\\'])
            || decode(href)?
                .as_bytes()
                .windows(3)
                .any(|s| s[0] == b'%' && s[1..].iter().all(u8::is_ascii_hexdigit))
        {
            return None;
        }
        let url = folder.join(href).ok()?;
        if url.origin() != folder.origin() || !url.username().is_empty() || url.password().is_some()
        {
            return None;
        }
        let folder = decode(folder.path())?;
        let path = decode(url.path())?;
        let filename = path.strip_prefix(&folder)?;
        if filename.split('/').any(str::is_empty) {
            return None;
        }
        return Some(url);
    }
    None
}

async fn resolve_talk_item(
    account: &Account,
    login: &str,
    password: &str,
    folder: &Url,
    id: &str,
) -> Option<Option<Url>> {
    let method = reqwest::Method::from_bytes(b"PROPFIND").ok()?;
    let mut response=account.client.request(method,folder.clone())
        .basic_auth(login,Some(password)).header("Depth","1").header("Content-Type","application/xml")
        .body(r#"<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop><oc:fileid/></d:prop></d:propfind>"#)
        .send().await.ok()?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Some(None);
    }
    if response.status() != reqwest::StatusCode::MULTI_STATUS {
        return None;
    }
    let mut xml = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        xml.try_reserve(chunk.len()).ok()?;
        xml.extend_from_slice(&chunk);
    }
    Some(talk_item(folder, &xml, id))
}

fn fallback(folder: &Url, reference: &str) -> Option<Url> {
    // A transmitted path describes the sender's view; never let a shared
    // message enumerate unrelated folders in the bot's account.
    let path = reference.trim_start_matches('/');
    let name = path.strip_prefix("Talk/").unwrap_or(path);
    if name.is_empty()
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || matches!(name, "." | "..")
    {
        return None;
    }
    let mut endpoint = folder.clone();
    endpoint.path_segments_mut().ok()?.pop_if_empty().push(name);
    Some(endpoint)
}

pub(crate) async fn download(
    account: &Account,
    id: Option<&str>,
    reference: Option<&str>,
) -> Option<reqwest::Response> {
    let login = account.value("login")?;
    let password = account.value("password")?;
    if login.contains(['/', ':', '\\'])
        || matches!(login.as_str(), "." | "..")
        || login.chars().any(char::is_control)
    {
        return None;
    }
    let mut folder = Url::parse(&account.base).ok()?;
    folder.path_segments_mut().ok()?.pop_if_empty().extend([
        "remote.php",
        "dav",
        "files",
        &login,
        "Talk",
        "",
    ]);
    let found = match id {
        Some(id) => resolve_talk_item(account, &login, &password, &folder, id).await?,
        None => None,
    };
    let endpoint = found.or_else(|| fallback(&folder, reference?))?;
    account
        .client
        .get(endpoint)
        .basic_auth(login, Some(password))
        .send()
        .await
        .ok()
}

#[test]
fn talk_uses_the_receiving_folder_even_for_absolute_dav_hrefs() {
    let folder =
        Url::parse("https://cloud.example.invalid/remote.php/dav/files/demo/Talk/").unwrap();
    let xml = |href: &str| {
        format!(
            r#"<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:response><d:href>{href}</d:href><d:propstat><d:prop><oc:fileid>42</oc:fileid></d:prop></d:propstat></d:response></d:multistatus>"#
        )
    };
    let valid = xml("/remote.php/dav/files/demo/Talk/report%20one.pdf");
    assert_eq!(
        talk_item(&folder, valid.as_bytes(), "42"),
        fallback(&folder, "/Talk/report one.pdf")
    );
    assert!(talk_item(&folder, valid.as_bytes(), "41").is_none());
    let nested = "/remote.php/dav/files/demo/Talk/reports/sales%2010%25.txt";
    let large = xml(nested).replace(
        "<d:response>",
        &format!("{}<d:response>", "<d:response/>".repeat(100_001)),
    );
    assert_eq!(
        talk_item(&folder, large.as_bytes(), "42").unwrap().path(),
        nested
    );
    for href in [
        "https://outside.invalid/remote.php/dav/files/demo/Talk/a",
        "/remote.php/dav/files/other/Talk/a",
        "../outside",
        "%2e%2e/outside",
    ] {
        assert!(talk_item(&folder, xml(href).as_bytes(), "42").is_none());
    }
    assert!(fallback(&folder, "/private/document").is_none());
}
