//! Nextcloud standalone signaling wire format.
use super::transport::IceServer;
use serde_json::{Value, json};
use url::Url;

pub(super) fn endpoint(base: &str, settings: &Value) -> Result<Url, ()> {
    let raw = [
        "signaling_url",
        "signalingUrl",
        "server",
        "hpbUrl",
        "hpb_url",
    ]
    .into_iter()
    .filter_map(|k| settings[k].as_str())
    .find(|s| !s.trim().is_empty())
    .or_else(|| {
        settings["servers"]
            .as_array()?
            .iter()
            .find_map(|s| s["server"].as_str())
    })
    .ok_or(())?
    .trim();
    let mut url = if raw.contains("://") {
        Url::parse(raw)
    } else {
        Url::parse(&format!("wss://{raw}"))
    }
    .map_err(|_| ())?;
    if !url.username().is_empty() || url.password().is_some() || !url.has_host() {
        return Err(());
    }
    let scheme = match url.scheme() {
        "https" | "wss" => "wss",
        "http" | "ws" if base.starts_with("http://") => "ws",
        _ => return Err(()),
    };
    url.set_scheme(scheme).map_err(|_| ())?;
    let path = url.path().trim_end_matches('/');
    let path = if path.ends_with("/spreed") {
        path.to_owned()
    } else {
        format!("{path}/spreed")
    };
    url.set_path(&path);
    url.set_fragment(None);
    Ok(url)
}

pub(super) fn hello(base: &str, settings: &Value, room: &str, session: &str, user: &str) -> Value {
    let auth = &settings["helloAuthParams"];
    let (version, params) =
        if let Some(token) = auth["2.0"]["token"].as_str().filter(|v| !v.is_empty()) {
            ("2.0", json!({"token":token}))
        } else if auth["1.0"].is_object() {
            ("1.0", auth["1.0"].clone())
        } else {
            ("1.0", json!({"token":room,"session":session,"userid":user}))
        };
    json!({"type":"hello","hello":{"version":version,"features":["chat-relay"],"auth":{"type":"client","url":base,"params":params}}})
}

pub(super) fn join(room: &str, session: &str, settings: &Value) -> Value {
    let mut payload = json!({"roomid":room,"sessionid":session});
    let f = &settings["federation"];
    if f.is_object() {
        let backend = f["url"].as_str().map(str::to_owned).or_else(|| {
            f["nextcloudServer"].as_str().map(|base| {
                format!(
                    "{}/ocs/v2.php/apps/spreed/api/v3/signaling/backend",
                    base.trim_end_matches('/')
                )
            })
        });
        payload["federation"] = json!({
            "roomid":f["roomid"].as_str().or(f["roomId"].as_str()),
            "signaling":f["signaling"].as_str().or(f["server"].as_str()),
            "url":backend,
            "token":f["token"].as_str().or(f["helloAuthParams"]["token"].as_str())
        });
    }
    json!({"type":"room","room":payload})
}

pub(super) fn servers(settings: &Value) -> Vec<IceServer> {
    ["stunservers", "turnservers"]
        .into_iter()
        .flat_map(|key| items(&settings[key]))
        .flat_map(|server| {
            let urls = if server["urls"].is_null() {
                &server["url"]
            } else {
                &server["urls"]
            };
            items(urls)
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(move |url| IceServer {
                    urls: vec![url.to_owned()],
                    username: server["username"].as_str().map(str::to_owned),
                    credential: server["credential"].as_str().map(str::to_owned),
                })
        })
        .take(16)
        .collect()
}

fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(v))
        .iter()
}

pub(super) fn message(to: &str, mut data: Value) -> Value {
    data["roomType"] = json!("video");
    if data["type"] != "requestoffer" {
        data["to"] = json!(to);
    }
    json!({"type":"message","message":{"recipient":{"type":"session","sessionid":to},"data":data}})
}

pub(super) fn description(to: &str, sid: &str, kind: &str, sdp: &str) -> Value {
    message(
        to,
        json!({"type":kind,"sid":sid,"payload":{"type":kind,"sdp":sdp}}),
    )
}

fn flags(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .or_else(|| value.as_bool().map(u64::from))
}

pub(super) fn participant(
    event: &Value,
    room: &str,
    local: &str,
    remote: &str,
    session: &mut Option<String>,
) -> Result<(), ()> {
    if event["target"] != "participants" || event["type"] != "update" {
        return Ok(());
    }
    for update in items(&event["update"]) {
        if update["roomid"].as_str().is_some_and(|id| id != room) {
            continue;
        }
        if update["all"] == true || update["all"] == "true" {
            if flags(&update["incall"]) == Some(0) {
                return Err(());
            }
            continue;
        }
        for u in items(&update["users"]) {
            let Some(id) = u["sessionId"]
                .as_str()
                .or(u["sessionid"].as_str())
                .filter(|s| !s.is_empty() && *s != local)
            else {
                continue;
            };
            let Some(flags) = flags(&u["inCall"]) else {
                continue;
            };
            let actor = u["userid"]
                .as_str()
                .or(u["userId"].as_str())
                .or(u["actorId"].as_str());
            if session.as_deref() == Some(id) && (flags == 0 || actor.is_some_and(|a| a != remote))
            {
                return Err(());
            }
            if flags == 0 {
                continue;
            }
            if actor.is_some_and(|a| !a.is_empty() && a != remote) {
                return Err(());
            }
            if actor == Some(remote) && flags & 6 != 0 && session.is_none() {
                *session = Some(id.to_owned());
            }
        }
    }
    Ok(())
}
