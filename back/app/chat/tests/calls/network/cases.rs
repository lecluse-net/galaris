#[test]
fn browser_calls_require_relay_and_only_alias_embedded_udp() {
    let network = |mode: &str, env: &str| {
        Network::configured(|name, default| {
            match name {
                "WEBRTC_TURN_MODE" => mode,
                "WEBRTC_TURN_RELAY_IP_RESOLVED" => "192.0.2.12",
                "WEBRTC_TURN_SHARED_SECRET" => "synthetic",
                "APP_ENV" => env,
                _ => default,
            }
            .into()
        })
    };
    let host = "v=0\r\na=candidate:local 1 UDP 1 192.0.2.1 5000 typ host\r\n";
    for env in ["prod", "test", "demo", ""] {
        assert!(network("embedded", env).answer(host.into()).is_err());
    }
    assert_eq!(
        network("embedded", "dev").answer(host.into()).unwrap(),
        host
    );
    let public = format!("{host}a=candidate:nat 1 udp 10 203.0.113.7 47011 typ relay\r\n");
    let embedded = network("embedded", "test");
    assert!(embedded.available());
    let tcp_only = Network::configured(|key, default| {
        match key {
            "WEBRTC_TURN_MODE" => "external",
            "WEBRTC_ICE_URLS" => {
                "turn:relay.example.test:3478?transport=tcp,turns:relay.example.test:5349"
            }
            "WEBRTC_TURN_SHARED_SECRET" => "synthetic",
            _ => default,
        }
        .to_owned()
    });
    assert!(!tcp_only.available());
    let account = embedded.backend("agent:1");
    assert!(account[0].urls[0].contains("host.docker.internal"));
    assert!(
        account[1]
            .username
            .as_deref()
            .unwrap()
            .ends_with(":galaris:agent:1")
    );
    let answer = embedded.answer(public.clone()).unwrap();
    assert!(answer.contains("192.0.2.12 47011 typ relay\r\na=candidate:nat"));
    assert_eq!(embedded.answer(answer.clone()).unwrap(), answer);
    assert_eq!(
        network("external", "prod").answer(public.clone()).unwrap(),
        public
    );
}
