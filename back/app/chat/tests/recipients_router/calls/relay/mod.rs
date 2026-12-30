use super::*;
use serde_json::json;

#[test]
fn credentials_match_python_turn_rest_and_expire_per_user() {
    let relay = Relay::configured(|key, default| {
        match key {
        "WEBRTC_TURN_MODE" => "external",
        "WEBRTC_TURN_TTL_SECONDS" => "600",
        "WEBRTC_TURN_SHARED_SECRET" => "shared-secret",
        "WEBRTC_ICE_URLS" => "stun:turn.example.test:3478,turn:turn.example.test:3478?transport=udp,stun:turn.example.test:3478",
        _ => default,
    }.to_owned()
    });
    let servers = json!(relay.servers(17, 1000));
    assert_eq!(
        servers,
        json!([
            {"urls":["stun:turn.example.test:3478"],"username":null,"credential":null},
            {"urls":["turn:turn.example.test:3478?transport=udp"],"username":"1600:galaris:user:17",
             "credential":"7Bvg8hndYU82M3uVmYOQqs+8EZc="}
        ])
    );
    for (user, now) in [(18, 1000), (17, 1001)] {
        assert_ne!(
            json!(relay.servers(user, now))[1]["credential"],
            servers[1]["credential"]
        );
    }
}

#[test]
fn embedded_includes_nat_alias_and_requires_authenticated_turn_even_in_dev() {
    let relay = Relay::configured(|key, default| {
        match key {
            "WEBRTC_TURN_SHARED_SECRET" => "synthetic",
            "APP_HOST" => "https://[2001:db8::1]:8080",
            "WEBRTC_TURN_RELAY_IP_RESOLVED" => "192.0.2.1",
            _ => default,
        }
        .to_owned()
    });
    assert_eq!(relay.urls.len(), 6);
    assert_eq!(relay.urls[1], "turn:[2001:db8::1]:3479?transport=udp");
    assert_eq!(relay.urls[5], "turn:192.0.2.1:3479?transport=tcp");
    for (mode, env, expected) in [
        ("disabled", "dev", false),
        ("embedded", "dev", false),
        ("external", "dev", true),
        ("external", "test", false),
        ("external", "prod", false),
    ] {
        let relay = Relay::configured(|key, default| {
            match key {
                "WEBRTC_TURN_MODE" => mode,
                "APP_ENV" => env,
                "WEBRTC_ICE_URLS" => "stun:stun.example.test,turn:turn.example.test",
                _ => default,
            }
            .to_owned()
        });
        assert_eq!(relay.available, expected);
        assert_eq!(relay.servers(1, 0).len(), usize::from(expected));
    }
}
