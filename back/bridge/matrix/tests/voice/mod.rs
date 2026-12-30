use super::*;
#[tokio::test]
async fn matrix_voice_listener_only_answers_verified_unencrypted_direct_rooms() {
    crate::core::tls::install_default();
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
    let mut large = event.clone();
    large["content"]["party_id"] = json!("é".repeat(513));
    large["content"]["offer"]["sdp"] = json!("a".repeat(1_000_001));
    assert!(key(&large["content"]["party_id"]).is_some());
    assert!(valid(&large, local, 1100));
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
