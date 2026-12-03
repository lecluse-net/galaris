use super::*;

fn deployment(values: &[(&str, &str)]) -> Result<IceDeployment, DeploymentError> {
    IceDeployment::from_lookup(|key| {
        values
            .iter()
            .find_map(|&(name, value)| (name == key).then(|| value.to_owned()))
            .ok_or(VarError::NotPresent)
    })
}

fn stun() -> Server {
    Server {
        url: "stun:relay.invalid".to_owned(),
        username: None,
        credential: None,
    }
}

fn tls_turn() -> Server {
    Server {
        url: "TURNS:relay.invalid:5349?transport=tcp".to_owned(),
        username: Some("1060:galaris:user:17".to_owned()),
        credential: Some("synthetic-credential".to_owned()),
    }
}

#[test]
fn loads_existing_defaults_and_only_the_resolved_alias() {
    let defaults = deployment(&[("WEBRTC_TURN_RELAY_IP", "192.0.2.7")]).unwrap();
    let policy = defaults.policy_input();
    assert_eq!(policy.application_env, "prod");
    assert_eq!(policy.application_host, "http://localhost:8484");
    assert_eq!(policy.mode, TurnMode::Embedded);
    assert_eq!(policy.turn_host, "auto");
    assert_eq!(policy.turn_port, 3479);
    assert_eq!(policy.ttl_seconds, 3600);
    assert!(policy.secret.is_empty());
    assert!(policy.relay_ip.is_none());

    let value = deployment(&[
        ("APP_ENV", ""),
        ("APP_HOST", "https://[2001:db8::1]:8443/path"),
        ("WEBRTC_TURN_PORT", " 65535 "),
        ("WEBRTC_TURN_TTL_SECONDS", "60"),
        ("WEBRTC_TURN_RELAY_IP", "192.0.2.7"),
        ("WEBRTC_TURN_RELAY_IP_RESOLVED", "2001:db8::7"),
        (
            "WEBRTC_TURN_SHARED_SECRET",
            " synthetic key with whitespace ",
        ),
    ])
    .unwrap();
    let policy = value.policy_input();
    assert_eq!(policy.application_env, "");
    assert_eq!(policy.application_host, "https://[2001:db8::1]:8443/path");
    assert_eq!(policy.turn_port, 65_535);
    assert_eq!(policy.ttl_seconds, 60);
    assert_eq!(policy.relay_ip, Some("2001:db8::7".parse().unwrap()));
    assert!(policy.secret == " synthetic key with whitespace ");
}

#[test]
fn active_invalid_settings_fail_without_disclosing_their_values() {
    let cases = [
        ("WEBRTC_TURN_MODE", "Embedded", DeploymentError::Mode),
        ("WEBRTC_TURN_PORT", "0", DeploymentError::Port),
        ("WEBRTC_TURN_PORT", "65536", DeploymentError::Port),
        ("WEBRTC_TURN_TTL_SECONDS", "59", DeploymentError::Lifetime),
        (
            "WEBRTC_TURN_TTL_SECONDS",
            "86401",
            DeploymentError::Lifetime,
        ),
        (
            "WEBRTC_TURN_HOST",
            "user:synthetic@relay.invalid",
            DeploymentError::Host,
        ),
        (
            "WEBRTC_TURN_RELAY_IP_RESOLVED",
            "::",
            DeploymentError::RelayAddress,
        ),
        (
            "WEBRTC_TURN_RELAY_IP_RESOLVED",
            "ff02::1",
            DeploymentError::RelayAddress,
        ),
        (
            "WEBRTC_TURN_RELAY_IP_RESOLVED",
            "not-an-address",
            DeploymentError::RelayAddress,
        ),
        (
            "WEBRTC_ICE_URLS",
            "turn:user:synthetic@relay.invalid",
            DeploymentError::ServerUri,
        ),
        (
            "WEBRTC_ICE_URLS",
            "https://relay.invalid",
            DeploymentError::ServerUri,
        ),
        (
            "WEBRTC_ICE_URLS",
            "turn:relay.invalid:0",
            DeploymentError::ServerUri,
        ),
    ];
    for (name, value, expected) in cases {
        let error = deployment(&[(name, value)]).err().unwrap();
        assert_eq!(error, expected, "setting {name}");
        if value.len() > 5 {
            assert!(!format!("{error} {error:?}").contains(value));
        }
    }
    let invalid_encoding =
        IceDeployment::from_lookup(|_| Err(VarError::NotUnicode("private".into())));
    assert_eq!(invalid_encoding.err(), Some(DeploymentError::Encoding));
    assert!(deployment(&[("WEBRTC_TURN_TTL_SECONDS", "86400")]).is_ok());
}

#[test]
fn disabled_and_production_without_a_relay_fail_before_interface_work() {
    let disabled = deployment(&[
        ("WEBRTC_TURN_MODE", "disabled"),
        ("WEBRTC_ICE_URLS", "not-an-ice-url"),
        ("WEBRTC_TURN_RELAY_IP_RESOLVED", "not-an-address"),
    ])
    .unwrap();
    assert_eq!(disabled.policy_input().mode, TurnMode::Disabled);
    let no_discovery = || -> Result<Vec<SocketAddr>, DeploymentError> {
        panic!("a disabled or relay-less deployment must not enumerate interfaces");
    };
    assert_eq!(
        disabled
            .peer_with_interfaces(vec![tls_turn()], no_discovery)
            .err(),
        Some(DeploymentError::NetworkUnavailable)
    );
    for application_env in ["prod", "test", "DEV", ""] {
        let raw = deployment(&[
            ("APP_ENV", application_env),
            ("WEBRTC_TURN_MODE", "external"),
        ])
        .unwrap();
        assert_eq!(
            raw.peer_with_interfaces(vec![stun()], no_discovery).err(),
            Some(DeploymentError::NetworkUnavailable)
        );
    }
    let embedded_dev = deployment(&[("APP_ENV", "dev")]).unwrap();
    assert_eq!(
        embedded_dev
            .peer_with_interfaces(vec![stun()], no_discovery)
            .err(),
        Some(DeploymentError::NetworkUnavailable)
    );
}

#[test]
fn socket_plan_has_one_bindable_non_scoped_interface_per_ip() {
    let addresses: [SocketAddr; 7] = [
        "0.0.0.0:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:1000".parse().unwrap(),
        "224.0.0.1:0".parse().unwrap(),
        "[fe80::1]:0".parse().unwrap(),
        "[ff02::1]:0".parse().unwrap(),
        "[::]:0".parse().unwrap(),
    ];
    let deployment = deployment(&[("APP_ENV", "dev"), ("WEBRTC_TURN_MODE", "external")]).unwrap();
    let direct = deployment
        .peer_with_interfaces(vec![stun()], || Ok(addresses))
        .unwrap();
    assert!(!direct.require_relay);
    assert!(!direct.ice.has_relay());
    assert!(direct.routes == LocalRoutes::All);
    assert_eq!(direct.interfaces, ["127.0.0.1".parse::<IpAddr>().unwrap()]);

    let relay = deployment
        .peer_with_interfaces(vec![tls_turn(), stun()], || Ok(addresses))
        .unwrap();
    let selected = relay.ice.relay.unwrap();
    assert_eq!(selected.host, "relay.invalid");
    assert_eq!(selected.port, 5349);
    assert!(selected.settings.urls == ["turns:relay.invalid:5349?transport=tcp"]);
    assert!(bindable_interfaces(addresses, false).is_empty());

    let system = deployment.peer_configuration(vec![stun()]).unwrap();
    assert!(!system.interfaces.is_empty());
    for ip in system.interfaces {
        assert!(UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok());
    }
}
