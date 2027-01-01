#[test]
fn desktop_frames_require_a_complete_jpeg_matching_the_active_session() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let session = Uuid::new_v4().to_string();
    for width in [12, 1601] {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, 10)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let data = STANDARD.encode(bytes.get_ref());
        let mut info = json!({"session_id":session,"width":width,"height":10,
            "geometry_generation":2,"frame":3,"uri":null});
        let mut reply = json!({"isError":false,"content":[
            {"type":"text","text":info.to_string()},
            {"type":"image","mimeType":"image/jpeg","data":data}
        ]});
        assert_eq!(desktop_frame(&reply, &session).as_ref(), Some(&reply));
        assert!(desktop_frame(&reply, "another-session").is_none());
        info["source_width"] = json!(width);
        info["source_height"] = json!(10);
        info["refreshed"] = json!(false);
        reply["content"][0]["text"] = json!(info.to_string());
        assert_eq!(desktop_frame(&reply, &session).as_ref(), Some(&reply));
        for (field, invalid) in [
            ("width", 13),
            ("height", 9),
            ("geometry_generation", 0),
            ("source_width", 11),
            ("refreshed", 1),
        ] {
            let saved = info[field].take();
            info[field] = json!(invalid);
            reply["content"][0]["text"] = json!(info.to_string());
            assert!(desktop_frame(&reply, &session).is_none());
            info[field] = saved;
        }
        reply["content"][0]["text"] = json!(info.to_string());
        let original = bytes.into_inner();
        let mut large = original[..2].to_vec();
        // JPEG permits multiple comment segments before the image.
        for _ in 0..6 {
            large.extend_from_slice(&[0xff, 0xfe, 0xff, 0xff]);
            large.resize(large.len() + 65533, b'x');
        }
        large.extend_from_slice(&original[2..]);
        reply["content"][1]["data"] = json!(STANDARD.encode(&large));
        assert!(desktop_frame(&reply, &session).is_some());
        let truncated = original[..original.len() - 2].to_vec();
        for invalid in [vec![0xff, 0xd8, 0xff], truncated] {
            reply["content"][1]["data"] = json!(STANDARD.encode(invalid));
            assert!(desktop_frame(&reply, &session).is_none());
        }
        reply["content"].as_array_mut().unwrap().pop();
        assert!(desktop_frame(&reply, &session).is_none());
    }
}

#[tokio::test]
async fn silent_discovery_times_out_but_a_slow_tool_can_finish() {
    use axum::{Json, Router, routing::post};
    use std::time::Duration;
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rpc", listener.local_addr().unwrap());
    let router = Router::new().route("/rpc", post(|Json(call): Json<Value>| async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        Json(json!({"jsonrpc":"2.0","id":call["id"],"result":{"ok":true}}))
    }));
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut session = Session {
        service: None,
        client: Client::builder().no_proxy().build().unwrap(),
        url: url.parse().unwrap(),
        headers: HeaderMap::new(),
        events: None,
        pool: sqlx::PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap(),
        grant: None,
        failure: "protocol",
        last_id: 0,
        discovery_timeout: Some(Duration::from_millis(50)),
    };
    assert!(session.exchange("tools/list", Some(1), json!({})).await.is_none());
    assert_eq!(session.failure, "timeout");
    let reply = session.exchange("tools/call", Some(2), json!({})).await;
    assert_eq!(reply, Some(json!({"ok":true})));
    session.discovery_timeout = None;
    assert!(session.exchange("tools/list", Some(3), json!({})).await.is_some());
    task.abort();
}

#[tokio::test]
async fn service_signal_uses_session_service_and_preserves_reply() {
    let pool = sqlx::PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap();
    let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = observed.clone();
    let source = pool.connect_options();
    let subscription = catalogue::CHANGES.on(catalogue::TOOLS_CHANGED, move |event| {
        if std::sync::Arc::ptr_eq(&source, &event.pool.connect_options()) {
            output.lock().unwrap().push(event.service);
        }
    });
    let frames = br#"data: {"jsonrpc":"2.0","method":"notifications/tools/list_changed","params":{"service":99}}

data: {"jsonrpc":"2.0","method":"notifications/resources/list_changed"}

data: {"jsonrpc":"2.0","id":9,"result":{"tools":[]}}

"#;
    assert_eq!(stream_response(frames, 9, &pool, Some(42)), Some(json!({"tools":[]})));
    assert!(stream_response(frames, 9, &pool, None).is_some());
    catalogue::CHANGES.off(subscription);
    assert_eq!(*observed.lock().unwrap(), [42]);
}
