use super::*;

#[test]
fn editor_commands_bind_the_session_and_only_discard_explicitly() {
    let id = Uuid::new_v4();
    let data = json!({"home":"/home/example","root":"/home/example/repo","mode":"read"});
    let open = Control::new(id, "open", data.clone()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&open.signed_payload()).unwrap(),
        json!({"root":"/home/example/repo","mode":"read"})
    );
    let (_, path, body) = open.broker();
    assert_eq!(path, "/sessions");
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["session"], json!(id));
    assert_eq!(body["home"], data["home"]);
    for discard in [false, true] {
        let stop = Control::new(id, "stop", json!(discard)).unwrap();
        assert_eq!(stop.signed_payload(), discard.to_string().into_bytes());
        let (method, path, _) = stop.broker();
        assert_eq!(method, "DELETE");
        let suffix = if discard { "?discard=true" } else { "" };
        assert_eq!(path, format!("/sessions/{id}{suffix}"));
    }
    assert!(Control::new(id, "stop", json!("true")).is_err());
    assert!(Control::new(id, "proxy", Value::Null).is_err());
}

#[test]
fn broker_uses_only_known_errors_and_bounds_untrusted_responses() {
    assert!(valid_control_token("synthetic broker token"));
    assert!(!valid_control_token("unsafe\r\nAuthorization: synthetic"));
    for (status, body, result) in [
        (204, "", Ok(())),
        (410, "expired", Err("gone")),
        (503, "Editor update in progress", Err("code_editor_updating")),
        (502, "synthetic private output", Err(UNAVAILABLE)),
    ] {
        let response = format!("HTTP/1.0 {status} Response\r\n\r\n{body}");
        assert_eq!(http_result(response.as_bytes()), Ok(result));
    }
    assert_eq!(
        http_result(&[b'x'; 16_385][..]),
        Err(ReadError::InvalidText)
    );
    let long = format!("HTTP/1.1 200 OK\r\n\r\n{}", "x".repeat(16_385));
    assert_eq!(http_result(long.as_bytes()), Ok(Ok(())));
}
