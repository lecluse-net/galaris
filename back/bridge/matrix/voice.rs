//! Matrix VoIP v1 over the existing authenticated Messenger sync.
use crate::{
    app::{
        chat::incoming::{self, Peer},
        messenger::{
            external_ingress::Scope,
            remote::{Account, json_response},
        },
        voice::listeners::{Call, current},
    },
    core::http::AppState,
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::JoinSet, time::timeout};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

fn key(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
}

fn millis(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn valid(event: &Value, local: &str, now: i64) -> bool {
    let content = &event["content"];
    let Some(sender) = key(&event["sender"]) else {
        return false;
    };
    let Some(lifetime) = millis(&content["lifetime"]) else {
        return false;
    };
    let Some(origin) = event["origin_server_ts"].as_i64() else {
        return false;
    };
    let age = match event["unsigned"].get("age") {
        None => 0,
        Some(value) => match millis(value) {
            Some(n) => n,
            None => return false,
        },
    };
    event["type"] == "m.call.invite"
        && sender != local
        && matches!(millis(&content["version"]), Some(1))
        && (content["invitee"].is_null() || content["invitee"] == "" || content["invitee"] == local)
        && key(&content["call_id"]).is_some()
        && content["offer"]["type"] == "offer"
        && content["offer"]["sdp"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 1_000_000)
        && lifetime > 0
        && age.max(now.saturating_sub(origin)) <= lifetime
}

mod outgoing;
#[cfg(test)]
pub(crate) use outgoing::LOCAL_PEER;
pub(crate) use outgoing::dial;

struct Invite<'a> {
    outgoing: Option<&'a crate::app::voice::listeners::outgoing::Dial>,
    room: String,
    id: String,
    local: String,
    remote: String,
    token: String,
    party: String,
    remote_party: Option<String>,
    account: Arc<Account>,
    scope: Scope,
    state: AppState,
}

impl Invite<'_> {
    async fn authorized(&self) -> bool {
        if let Some(dial) = self.outgoing {
            self.live_identity() && dial.current(&self.state, &self.account).await
        } else {
            current(&self.state, self.scope, &self.account).await
        }
    }

    fn live_identity(&self) -> bool {
        matches!(super::active_identity(self.scope.connection_id,&self.account),
            Some((local,token)) if local == self.local && token == self.token)
    }

    fn endpoint(&self, path: &[&str]) -> Option<Url> {
        let mut url = Url::parse(&self.account.base).ok()?;
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["_matrix", "client", "v3", "rooms", &self.room])
            .extend(path);
        Some(url)
    }

    async fn emit(&self, kind: &str, content: Value) -> Option<()> {
        if !self.authorized().await {
            return None;
        }
        self.send(kind, content).await
    }

    async fn send(&self, kind: &str, mut content: Value) -> Option<()> {
        let url = self.endpoint(&["send", kind, &Uuid::new_v4().simple().to_string()])?;
        content["party_id"] = json!(self.party);
        content["version"] = json!("1");
        content["call_id"] = json!(self.id);
        json_response(
            self.account
                .client
                .put(url)
                .bearer_auth(&self.token)
                .json(&content),
        )
        .await?["event_id"]
            .as_str()?;
        Some(())
    }

    async fn direct(&self) -> Option<bool> {
        if !self.authorized().await {
            return None;
        }
        direct_room(
            &self.account.client,
            self.endpoint(&[])?,
            &self.token,
            &self.local,
            &self.remote,
        )
        .await
    }

    async fn signal(&self, peer: &Peer, events: &mut mpsc::Receiver<Value>) {
        while let Some(event) = events.recv().await {
            let content = &event["content"];
            if event["sender"] != self.remote
                || content["call_id"] != self.id
                || self
                    .remote_party
                    .as_deref()
                    .is_some_and(|party| content["party_id"] != party)
            {
                continue;
            }
            match event["type"].as_str() {
                Some("m.call.select_answer")
                    if key(&content["selected_party_id"])
                        .is_some_and(|party| party != self.party) =>
                {
                    return;
                }
                Some("m.call.hangup" | "m.call.reject" | "m.call.negotiate") => return,
                Some("m.call.candidates") => {
                    apply_candidates(peer, content).await;
                }
                _ => {}
            }
        }
    }

    async fn revoked(&self) {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            if !self.live_identity()
                || timeout(Duration::from_secs(5), self.direct())
                    .await
                    .ok()
                    .flatten()
                    != Some(true)
            {
                return;
            }
        }
    }

    async fn answer(
        &self,
        event: Value,
        mut events: mpsc::Receiver<Value>,
        stop: CancellationToken,
    ) -> Option<()> {
        let prepare = async {
            if !self.direct().await? {
                let _ = self
                    .emit("m.call.reject", json!({"reason":"user_hangup"}))
                    .await;
                return None;
            }
            incoming::answer(
                self.scope.agent_id,
                event["content"]["offer"]["sdp"].as_str()?,
            )
            .await
        };
        let (peer, audio, sdp) = tokio::select! {
            _=stop.cancelled()=>return None,
            result=prepare=>result?,
        };
        if stop.is_cancelled() || !valid(&event, &self.local, chrono::Utc::now().timestamp_millis())
        {
            peer.close().await;
            return None;
        }
        let Some(mut call) = Call::start(
            &self.state,
            self.scope,
            &self.account,
            &self.room,
            &self.id,
            &self.local,
            &self.remote,
        )
        .await
        else {
            peer.close().await;
            return None;
        };
        let exchange = async {
            let signal_answer = async {
                if self.direct().await != Some(true) {
                    return None;
                }
                self.emit(
                    "m.call.answer",
                    json!({"answer":{"type":"answer","sdp":sdp}}),
                )
                .await?;
                let candidates = candidates(&sdp);
                if !candidates.is_empty() {
                    self.emit("m.call.candidates", json!({"candidates":candidates}))
                        .await?;
                }
                Some(())
            };
            tokio::select! {
                biased;
                _=call.revoked()=>return Some(false),
                result=signal_answer=>result?,
            }
            Some(call.run(&peer, audio).await)
        };
        let (failed, remote_ended) = tokio::select! {
            biased;
            _=stop.cancelled()=>(false,false),
            _=self.revoked()=>(true,true),
            _=self.signal(&peer,&mut events)=>(false,true),
            result=exchange=>(result.unwrap_or(true),false),
        };
        peer.close().await;
        call.finish(failed).await;
        if !remote_ended {
            let _ = timeout(
                Duration::from_secs(3),
                self.emit("m.call.hangup", json!({"reason":"user_hangup"})),
            )
            .await;
        }
        Some(())
    }
}

pub(super) async fn direct_room(
    client: &reqwest::Client,
    mut room: Url,
    token: &str,
    local: &str,
    remote: &str,
) -> Option<bool> {
    let mut encryption = room.clone();
    encryption
        .path_segments_mut()
        .ok()?
        .extend(["state", "m.room.encryption"]);
    let response = client
        .get(encryption)
        .bearer_auth(token)
        .send()
        .await
        .ok()?;
    if response.status() != reqwest::StatusCode::NOT_FOUND {
        return None;
    }
    room.path_segments_mut().ok()?.push("joined_members");
    let response = json_response(client.get(room).bearer_auth(token)).await?;
    let members = response["joined"].as_object()?;
    Some(members.len() == 2 && members.contains_key(local) && members.contains_key(remote))
}

async fn apply_candidates(peer: &Peer, content: &Value) {
    for raw in content["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .take(128)
    {
        let Some(value) = raw["candidate"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 4096)
        else {
            continue;
        };
        let _ = peer
            .candidate(
                Some(value),
                raw["sdpMid"].as_str().map(str::to_owned),
                raw["sdpMLineIndex"]
                    .as_u64()
                    .and_then(|n| n.try_into().ok()),
            )
            .await;
    }
}

fn candidates(sdp: &str) -> Vec<Value> {
    let mut list = Vec::new();
    let mut index = -1i32;
    let mut mid = None;
    for line in sdp.lines() {
        if line.starts_with("m=") {
            index += 1;
            mid = None;
        } else if let Some(value) = line.strip_prefix("a=mid:") {
            mid = Some(value)
        } else if index >= 0 && line.starts_with("a=candidate:") {
            list.push(json!({"candidate":&line[2..],"sdpMid":mid,"sdpMLineIndex":index}));
        }
    }
    list
}

pub(crate) async fn listen(
    state: AppState,
    scope: Scope,
    account: Arc<Account>,
    stop: CancellationToken,
) {
    let mut events = super::subscribe(scope.connection_id);
    let drain = stop.child_token();
    let mut jobs = JoinSet::new();
    let mut rooms = HashMap::<String, (String, mpsc::Sender<Value>, CancellationToken)>::new();
    loop {
        let (room, event) = tokio::select! {
            biased;
            _=stop.cancelled()=>break,
            Some(done)=jobs.join_next(),if !jobs.is_empty()=>{
                if let Ok(Some(room))=done{rooms.remove(&room);}
                continue;
            }
            event=events.recv()=>match event{Ok(event)=>event,Err(_)=>break},
        };
        if !room.starts_with('!') || room.len() > 512 {
            continue;
        }
        if event["type"] != "m.call.invite" {
            if let Some((id, sender, stop)) = rooms.get(&room)
                && event["content"]["call_id"] == id.as_str()
                && sender.try_send(event).is_err()
            {
                stop.cancel();
            }
            continue;
        }
        let Some((local, token)) = super::active_identity(scope.connection_id, &account) else {
            continue;
        };
        if !valid(&event, &local, chrono::Utc::now().timestamp_millis()) || jobs.len() >= 16 {
            continue;
        }
        let content = &event["content"];
        let invite = Invite {
            outgoing: None,
            room: room.clone(),
            id: content["call_id"].as_str().unwrap().into(),
            local,
            token,
            remote: event["sender"].as_str().unwrap().into(),
            party: Uuid::new_v4().simple().to_string(),
            remote_party: key(&content["party_id"]).map(str::to_owned),
            scope,
            account: account.clone(),
            state: state.clone(),
        };
        if let Some((id, _, _)) = rooms.get(&room) {
            if id == &invite.id {
                continue;
            }
            jobs.spawn(async move {
                if invite.direct().await == Some(true) {
                    let _ = invite
                        .emit("m.call.reject", json!({"reason":"user_busy"}))
                        .await;
                }
                None
            });
        } else {
            let (send, recv) = mpsc::channel(64);
            let stop = drain.child_token();
            rooms.insert(room.clone(), (invite.id.clone(), send, stop.clone()));
            jobs.spawn(async move {
                let _ = invite.answer(event, recv, stop).await;
                Some(room)
            });
        }
    }
    drain.cancel();
    while jobs.join_next().await.is_some() {}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn matrix_voice_listener_only_answers_verified_unencrypted_direct_rooms() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        use axum::{Json, Router, extract::Path, http::StatusCode, routing::get};
        let app = Router::new()
            .route(
                "/{room}/state/m.room.encryption",
                get(|Path(room): Path<String>| async move {
                    match room.as_str() {
                        "encrypted" => StatusCode::OK,
                        "inaccessible" => StatusCode::FORBIDDEN,
                        _ => StatusCode::NOT_FOUND,
                    }
                }),
            )
            .route(
                "/{room}/joined_members",
                get(|Path(room): Path<String>| async move {
                    let mut joined = json!({"@bot:test":{},"@caller:test":{}});
                    if room == "group" {
                        joined["@other:test"] = json!({});
                    }
                    Json(json!({"joined":joined}))
                }),
            );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (room, remote, expected) in [
            ("direct", "@caller:test", Some(true)),
            ("direct", "@other:test", Some(false)),
            ("group", "@caller:test", Some(false)),
            ("encrypted", "@caller:test", None),
            ("inaccessible", "@caller:test", None),
        ] {
            let url = Url::parse(&format!("{base}{room}")).unwrap();
            assert_eq!(
                direct_room(&client, url, "synthetic", "@bot:test", remote).await,
                expected
            );
        }
        server.abort();
    }
    #[test]
    fn matrix_voice_listener_rejects_stale_self_and_misdirected_invites() {
        let local = "@bot:example.invalid";
        let event = json!({"type":"m.call.invite","sender":"@guest:example.invalid","origin_server_ts":1000,
            "unsigned":{"age":2},"content":{"invitee":local,"version":"1","lifetime":100,"call_id":"c",
                "offer":{"type":"offer","sdp":"v=0"}}});
        assert!(valid(&event, local, 1100));
        assert!(!valid(&event, local, 1101));
        for (path, value) in [
            ("/unsigned/age", json!(101)),
            ("/sender", json!(local)),
            ("/content/invitee", json!("@else:example.invalid")),
            ("/content/version", json!("0")),
            ("/content/offer/sdp", json!("")),
            ("/content/call_id", json!(null)),
        ] {
            let mut changed = event.clone();
            *changed.pointer_mut(path).unwrap() = value;
            assert!(!valid(&changed, local, 1050));
        }
        let line = "candidate:1 1 udp 100 192.0.2.5 12000 typ relay";
        assert_eq!(
            candidates(&format!(
                "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:ad\r\na={line}\r\n"
            )),
            vec![json!({"candidate":line,"sdpMid":"ad","sdpMLineIndex":0})]
        );
    }
}
