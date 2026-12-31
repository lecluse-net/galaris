//! Standalone signaling. The publisher belongs to this connection. The
//! subscriber is bound to the peer identified by Talk's participants update.
use super::{MediaPeer, wire};
use crate::core::settings::remote_control;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    net::TcpStream,
    time::interval,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const PROTOCOL: &str = "com.nextcloud.spreed-signaling-v1";

async fn send(socket: &mut Socket, data: Value) -> Result<(), ()> {
    remote_control(5, socket.send(Message::Text(data.to_string().into())))
        .await.map_err(|_| ())?.map_err(|_| ())
}

async fn read(socket: &mut Socket) -> Result<Value, ()> {
    loop {
        let message = socket.next().await.ok_or(())?.map_err(|_| ())?;
        match message {
            Message::Text(_) | Message::Binary(_) => {
                return serde_json::from_slice(message.into_data().as_ref()).map_err(|_| ());
            }
            Message::Close(_) => return Err(()),
            _ => {}
        }
    }
}

async fn expect(socket: &mut Socket, kind: &str) -> Result<Value, ()> {
    loop {
        let v = read(socket).await?;
        if v["type"] == kind {
            return Ok(v);
        }
        if v["type"] == "error" || v["type"] == "bye" {
            return Err(());
        }
    }
}

pub(super) struct Link<'a, Peer: MediaPeer> {
    ws: Socket,
    settings: &'a Value,
    room: &'a str,
    remote: &'a str,
    local: String,
    sender: Option<String>,
    sid: String,
    pub publisher: Peer,
    output: Option<Peer::Audio>,
    answered: bool,
    subscriber: Option<(String, Peer, Option<Peer::Audio>)>,
    pending: Vec<(String, String, Value)>,
}

impl<'a, Peer: MediaPeer> Link<'a, Peer> {
    pub(super) async fn open(
        base: &str,
        room: &'a str,
        remote: &'a str,
        session: &str,
        user: &str,
        settings: &'a Value,
    ) -> Result<Self, ()> {
        let url = wire::endpoint(base, settings)?;
        let mut req = url.as_str().into_client_request().map_err(|_| ())?;
        req.headers_mut()
            .insert("Sec-WebSocket-Protocol", PROTOCOL.parse().map_err(|_| ())?);
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(Some(crate::core::allocation_capacity()))
            .write_buffer_size(0);
        let (mut ws, _) = remote_control(20, connect_async_with_config(req, Some(config), true))
            .await.map_err(|_| ())?
            .map_err(|_| ())?;
        send(&mut ws, wire::hello(base, settings, room, session, user)).await?;
        let hello = remote_control(20, expect(&mut ws, "hello")).await.map_err(|_| ())??;
        let local = hello["hello"]["sessionid"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(())?
            .to_owned();
        if !hello["hello"]["server"]["features"]
            .as_array()
            .is_some_and(|fs| fs.iter().any(|f| f == "mcu"))
        {
            return Err(());
        }
        send(&mut ws, wire::join(room, session, settings)).await?;
        let joined = remote_control(20, expect(&mut ws, "room")).await.map_err(|_| ())??;
        if joined["room"]["roomid"] != room {
            return Err(());
        }
        let (publisher, sdp, output) = Peer::publish(wire::servers(settings))
            .await
            .map_err(|_| ())?;
        let sid = Uuid::new_v4().simple().to_string();
        send(&mut ws, wire::description(&local, &sid, "offer", &sdp)).await?;
        let mut link = Self {
            ws,
            settings,
            room,
            remote,
            local,
            sender: None,
            sid,
            publisher,
            output: Some(output),
            answered: false,
            subscriber: None,
            pending: Vec::new(),
        };
        remote_control(45, async {
            while !link.answered {
                link.next().await?;
            }
            Ok::<_, ()>(())
        }).await.map_err(|_| ())??;
        Ok(link)
    }

    async fn next(&mut self) -> Result<(), ()> {
        let msg = read(&mut self.ws).await?;
        match msg["type"].as_str() {
            Some("bye") => Err(()),
            Some("error")
                if !matches!(
                    msg["error"]["code"].as_str(),
                    Some("no_such_client" | "processing_failed")
                ) =>
            {
                Err(())
            }
            Some("event") => wire::participant(
                &msg["event"],
                self.room,
                &self.local,
                self.remote,
                &mut self.sender,
            ),
            Some("message") => self.signal(&msg["message"]).await,
            _ => Ok(()),
        }
    }

    async fn signal(&mut self, message: &Value) -> Result<(), ()> {
        let data = &message["data"];
        if data["roomType"].as_str().is_some_and(|t| t != "video") {
            return Ok(());
        }
        let sender = message["sender"]["sessionid"].as_str();
        let Some(from) = sender.or_else(|| data["from"].as_str()) else {
            return Ok(());
        };
        if data["from"].as_str().is_some_and(|id| id != from) {
            return Ok(());
        }
        let publisher = from == self.local;
        if !publisher && self.sender.as_deref() != Some(from) {
            return Ok(());
        }
        let sid = data["sid"].as_str().unwrap_or_default();
        let payload = &data["payload"];
        match data["type"].as_str() {
            Some("answer")
                if publisher && !self.answered && (sid.is_empty() || sid == self.sid) =>
            {
                self.publisher
                    .apply_answer(payload["sdp"].as_str().ok_or(())?)
                    .await
                    .map_err(|_| ())?;
                self.answered = true;
            }
            Some("offer") if !publisher && self.subscriber.is_none() => {
                let (peer, sdp, input) = Peer::subscribe(
                    payload["sdp"].as_str().ok_or(())?,
                    wire::servers(self.settings),
                )
                .await
                .map_err(|_| ())?;
                send(&mut self.ws, wire::description(from, sid, "answer", &sdp)).await?;
                self.subscriber = Some((sid.to_owned(), peer, Some(input)));
            }
            Some(kind @ ("candidate" | "endOfCandidates")) => {
                let candidate = if kind == "candidate" {
                    payload["candidate"].clone()
                } else {
                    Value::Null
                };
                self.pending.push((from.into(), sid.into(), candidate));
            }
            _ => return Ok(()),
        }
        let (expected, peer) = if publisher {
            if !self.answered {
                return Ok(());
            }
            (&self.sid, &self.publisher)
        } else if let Some((id, peer, _)) = &self.subscriber {
            (id, peer)
        } else {
            return Ok(());
        };
        for (src, id, c) in std::mem::take(&mut self.pending) {
            if src != from {
                self.pending.push((src, id, c));
                continue;
            }
            if !id.is_empty() && id != *expected {
                continue;
            }
            let _ = peer
                .candidate(
                    c["candidate"].as_str(),
                    c["sdpMid"].as_str().map(str::to_owned),
                    c["sdpMLineIndex"]
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok()),
                )
                .await;
        }
        Ok(())
    }

    pub(super) async fn audio(&mut self) -> Result<Peer::Audio, ()> {
        let mut retry = interval(Duration::from_secs(2));
        loop {
            if let Some((_, subscriber, _)) = &self.subscriber {
                let peer = subscriber.clone();
                // Start once after the offer, independently of signaling traffic.
                let connected = remote_control(45, peer.connected());
                tokio::pin!(connected);
                loop {
                    tokio::select! {
                        ready=&mut connected=>{
                            if !matches!(ready, Ok(true)){return Err(())}
                            let output=self.output.take().ok_or(())?;
                            let input=self.subscriber.as_mut().ok_or(())?.2.take().ok_or(())?;
                            return Ok(Peer::duplex(output,input));
                        }
                        result=self.next()=>result?,
                    }
                }
            } else {
                tokio::select! {
                    result=self.next()=>result?,
                    _=retry.tick()=>{
                        if let Some(to)=self.sender.as_deref(){
                            send(&mut self.ws,wire::message(to,json!({"type":"requestoffer"}))).await?;
                            for (kind,name) in [("unmute","audio"),("mute","video")]{
                                send(&mut self.ws,wire::message(to,json!({"type":kind,"payload":{"name":name}}))).await?;
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) async fn monitor(&mut self) -> Result<(), ()> {
        let subscriber = self.subscriber.as_ref().ok_or(())?.1.clone();
        let mut heartbeat = interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                _=subscriber.ended()=>return Ok(()),
                result=self.next()=>result?,
                _=heartbeat.tick()=>remote_control(4, self.ws.send(Message::Ping(Default::default())))
                    .await.map_err(|_|())?.map_err(|_|())?,
            }
        }
    }

    pub(super) async fn close(mut self, timeout: Duration) {
        let mut ws = self.ws;
        super::finalize(timeout, async move { let _ = ws.close(None).await; });
        tokio::join!(self.publisher.close(), async {
            if let Some((_, peer, _)) = self.subscriber.take() {
                peer.close().await;
            }
        });
    }
}
