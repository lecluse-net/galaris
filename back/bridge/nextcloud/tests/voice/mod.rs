use super::*;

use serde_json::{Value, json};

#[test]
fn talk_signaling_rejects_downgrade_and_tracks_the_authorized_participant() {
    let urls = (0..17)
        .map(|id| format!("turn:relay{id}.example.test"))
        .collect::<Vec<_>>();
    assert_eq!(
        wire::servers(&json!({"turnservers":[{"urls":urls}]})).len(),
        17
    );
    let base = "https://cloud.example.test";
    let settings = json!({"servers":[{"server":"https://voice.example.test/hpb/"}],
        "turnservers":[{"urls":["turn:relay.example.test"],"username":"example","credential":"example"}]});
    assert_eq!(
        wire::endpoint(base, &settings).unwrap().as_str(),
        "wss://voice.example.test/hpb/spreed"
    );
    assert!(wire::endpoint(base, &json!({"server":"http://voice.example.test"})).is_err());
    assert_eq!(wire::servers(&settings).len(), 1);
    let mut peer = None;
    let update = |flags: Value| json!({"target":"participants","type":"update","update":{"users":[{"sessionId":"a","userid":"caller","inCall":flags}]}});
    let apply =
        |peer: &mut Option<String>, ev: Value| wire::participant(&ev, "room", "me", "caller", peer);
    apply(&mut peer, update(json!(true))).unwrap();
    assert!(peer.is_none());
    apply(&mut peer, update(json!("3"))).unwrap();
    assert_eq!(peer.as_deref(), Some("a"));
    assert!(apply(&mut peer, update(json!(0))).is_err());
    assert!(apply(&mut peer,json!({"target":"participants","type":"update","update":{"users":{"sessionId":"b","userid":"stranger","inCall":3}}})).is_err());
    assert!(
        apply(
            &mut peer,
            json!({"target":"participants","type":"update","update":{"all":true,"incall":0}})
        )
        .is_err()
    );
}

#[cfg(galaris_server)]
#[tokio::test]
async fn talk_hpb_negotiates_two_real_media_legs_and_honors_hangup() {
    use crate::modules::test_media as transport;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{
        WebSocketStream, accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
        },
    };

    type Mock = WebSocketStream<TcpStream>;

    async fn read(ws: &mut Mock) -> Value {
        let msg = ws.next().await.unwrap().unwrap();
        serde_json::from_slice(&msg.into_data()).unwrap()
    }

    async fn send(ws: &mut Mock, v: Value) {
        ws.send(Message::Text(v.to_string().into())).await.unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let settings = json!({"server":url,"helloAuthParams":{"2.0":{"token":"synthetic"}}});
    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(tcp, |req: &Request, mut resp: Response| {
            assert_eq!(req.uri().path(), "/spreed");
            let protocol = req.headers()["Sec-WebSocket-Protocol"].clone();
            assert_eq!(protocol, "com.nextcloud.spreed-signaling-v1");
            resp.headers_mut()
                .insert("Sec-WebSocket-Protocol", protocol);
            Ok(resp)
        })
        .await
        .unwrap();
        assert_eq!(
            read(&mut ws).await["hello"]["auth"]["params"]["token"],
            "synthetic"
        );
        send(
            &mut ws,
            json!({"type":"hello","hello":{"sessionid":"self","server":{"features":["mcu"]}}}),
        )
        .await;
        assert_eq!(read(&mut ws).await["room"]["sessionid"], "nc");
        send(&mut ws, json!({"type":"room","room":{"roomid":"room"}})).await;
        let offer = read(&mut ws).await;
        let data = &offer["message"]["data"];
        assert_eq!(data["type"], "offer");
        let (sink, sdp, mut down) =
            transport::subscribe(data["payload"]["sdp"].as_str().unwrap(), vec![])
                .await
                .unwrap();
        send(&mut ws,json!({"type":"event","event":{"target":"participants","type":"update","update":{"users":[{"sessionId":"peer","userid":"caller","inCall":3}]}}})).await;
        send(&mut ws,json!({"type":"message","message":{"sender":{"sessionid":"self"},"data":{"type":"answer","sid":data["sid"],"payload":{"sdp":sdp}}}})).await;
        let request = read(&mut ws).await;
        assert_eq!(request["message"]["recipient"]["sessionid"], "peer");
        assert_eq!(request["message"]["data"]["type"], "requestoffer");
        let (source, sdp, up) = transport::publish(vec![]).await.unwrap();
        send(&mut ws,json!({"type":"message","message":{"sender":{"sessionid":"peer"},"data":{"type":"offer","sid":"call","payload":{"sdp":sdp}}}})).await;
        loop {
            let reply = read(&mut ws).await;
            let data = &reply["message"]["data"];
            if data["type"] == "answer" {
                assert_eq!(data["sid"], "call");
                source
                    .apply_answer(data["payload"]["sdp"].as_str().unwrap())
                    .await
                    .unwrap();
                break;
            }
        }
        assert!(source.connected().await && sink.connected().await);
        loop {
            if down
                .incoming
                .recv()
                .await
                .unwrap()
                .iter()
                .any(|v| v.unsigned_abs() > 300)
            {
                break;
            }
        }
        up.outgoing.send(vec![0; 480]).await.unwrap();
        up.drained().await;
        send(&mut ws, json!({"type":"bye"})).await;
        tokio::join!(source.close(), sink.close());
    };
    let client = async {
        let mut link = hpb::Link::<transport::Peer>::open(
            "http://localhost",
            "room",
            "caller",
            "nc",
            "local",
            &settings,
        )
        .await
        .unwrap();
        let mut stream = link.audio().await.unwrap();
        assert_eq!(stream.incoming.recv().await.unwrap().len(), 480);
        for _ in 0..10 {
            stream
                .outgoing
                .send(
                    (0..480)
                        .map(|k| ((k as f32 * std::f32::consts::TAU / 60.).sin() * 8000.) as i16)
                        .collect(),
                )
                .await
                .unwrap();
        }
        let _ = link.monitor().await;
        link.close(Duration::ZERO).await;
    };
    tokio::time::timeout(Duration::from_secs(18), async {
        tokio::join!(server, client);
    })
    .await
    .unwrap();
}
