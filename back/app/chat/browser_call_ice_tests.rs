use super::{Configuration, IcePolicy, TurnMode};

use galaris_voice::{
    ice_deployment::{IceDeployment, TurnMode as DeploymentMode},
    rtc_ice::Server,
};

fn configuration() -> Configuration<'static> {
    Configuration {
        application_env: "test",
        application_host: "https://chat.example.invalid:8443/path",
        mode: TurnMode::Embedded,
        configured_urls: "",
        turn_host: "auto",
        turn_port: 3478,
        relay_ip: Some("192.0.2.7".parse().unwrap()),
        secret: "synthetic-turn-key",
        ttl_seconds: 3600,
    }
}

#[test]
fn embedded_turn_has_distinct_local_and_public_routes_and_scoped_credentials() {
    let policy = IcePolicy::from_configuration(configuration()).unwrap();
    assert!(policy.network_available());
    let browser = policy.for_browser(17, 1000).unwrap();
    let peer = policy.for_peer(17, 1000).unwrap();
    assert_eq!(
        browser
            .iter()
            .flat_map(|server| &server.urls)
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "stun:chat.example.invalid:3478",
            "turn:chat.example.invalid:3478?transport=udp",
            "turn:chat.example.invalid:3478?transport=tcp",
            "stun:192.0.2.7:3478",
            "turn:192.0.2.7:3478?transport=udp",
            "turn:192.0.2.7:3478?transport=tcp",
        ]
    );
    assert_eq!(peer.len(), 3);
    assert_eq!(
        peer[1].urls,
        ["turn:host.docker.internal:3478?transport=udp"]
    );
    assert_eq!(browser[0].username, None);
    assert_eq!(browser[0].credential, None);
    assert_eq!(browser[1].username.as_deref(), Some("4600:galaris:user:17"));
    // Independent OpenSSL HMAC-SHA1 with the synthetic configured key.
    assert_eq!(
        browser[1].credential.as_deref(),
        Some("xpVseCiOkoE+NUr8sln0Lw/Hffc=")
    );
    assert_eq!(peer[1].credential, browser[1].credential);
    assert_ne!(
        policy.for_browser(18, 1000).unwrap()[1].credential,
        browser[1].credential
    );
    assert_ne!(
        policy.for_browser(17, 1001).unwrap()[1].credential,
        browser[1].credential
    );
    assert!(policy.for_browser(0, 1000).is_err());
    assert!(policy.for_browser(17, u64::MAX).is_err());
}

#[test]
fn only_exact_external_development_mode_can_use_stun_without_credentials() {
    for application_env in ["prod", "test", "DEV", ""] {
        let policy = IcePolicy::from_configuration(Configuration {
            application_env,
            mode: TurnMode::External,
            configured_urls: "stun:relay.invalid, turn:relay.invalid, stun:relay.invalid",
            secret: "",
            ..configuration()
        })
        .unwrap();
        assert!(!policy.network_available());
        let servers = policy.for_browser(17, 1000).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].urls, ["stun:relay.invalid"]);
    }
    let development = IcePolicy::from_configuration(Configuration {
        application_env: "dev",
        mode: TurnMode::External,
        configured_urls: "stun:relay.invalid",
        secret: "",
        ..configuration()
    })
    .unwrap();
    assert!(development.network_available());
    assert!(development.admits_answer("v=0"));
    let embedded = IcePolicy::from_configuration(Configuration {
        application_env: "dev",
        secret: "",
        ..configuration()
    })
    .unwrap();
    assert!(!embedded.network_available());
    let disabled = IcePolicy::from_configuration(Configuration {
        mode: TurnMode::Disabled,
        configured_urls: "turn:relay.invalid",
        ..configuration()
    })
    .unwrap();
    assert!(!disabled.network_available());
    assert!(disabled.for_browser(17, 1000).unwrap().is_empty());
    assert!(disabled.for_peer(17, 1000).unwrap().is_empty());
    assert!(
        IcePolicy::from_configuration(Configuration {
            configured_urls: "https://relay.invalid",
            ..configuration()
        })
        .is_err()
    );
    let external = IcePolicy::from_configuration(Configuration {
        mode: TurnMode::External,
        configured_urls: "turns:relay.invalid:5349?transport=tcp, stun:relay.invalid, turns:relay.invalid:5349?transport=tcp",
        ..configuration()
    }).unwrap();
    assert!(external.network_available());
    let browser = external.for_browser(17, 1000).unwrap();
    assert_eq!(browser.len(), 2);
    assert_eq!(browser[0].urls, ["turns:relay.invalid:5349?transport=tcp"]);
    assert!(external.for_peer(17, 1000).unwrap() == browser);
}

#[test]
fn production_requires_a_real_relay_candidate_and_embedded_aliases_are_idempotent() {
    let embedded = IcePolicy::from_configuration(configuration()).unwrap();
    for non_relay in [
        "a=candidate:1 1 udp 2122260223 203.0.113.1 55950 typ host extension typ relay",
        "a=comment:a=candidate:1 1 udp 2122260223 203.0.113.1 55950 typ relay",
        "a=candidate:1 1 udp 2122260223 unknown-address 55950 typ relay",
        "a=candidate:1 1 udp 2122260223 203.0.113.1 0 typ relay",
    ] {
        assert!(!embedded.admits_answer(non_relay));
        assert_eq!(embedded.with_embedded_relay_alias(non_relay), non_relay);
    }
    let udp = "a=candidate:relay 1 UDP 2122260223 203.0.113.1 55950 typ relay raddr 198.51.100.1 rport 50000";
    let tcp = "a=candidate:tcp 1 TCP 2122260223 2001:db8::1 55950 typ relay tcptype passive";
    let sdp = format!("v=0\r\n{udp}\r\n{tcp}\r\n");
    assert!(embedded.admits_answer(&sdp));
    let augmented = embedded.with_embedded_relay_alias(&sdp);
    let lines: Vec<_> = augmented.lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[1], udp);
    assert_eq!(lines[3], tcp);
    assert!(lines[2].starts_with("a=candidate:"));
    assert_eq!(
        lines[2].split_ascii_whitespace().next().unwrap().len(),
        "a=candidate:".len() + 32
    );
    assert!(lines[2].contains(" 192.0.2.7 55950 typ relay raddr 198.51.100.1 rport 50000"));
    assert!(augmented.ends_with("\r\n"));
    assert_eq!(embedded.with_embedded_relay_alias(&augmented), augmented);
    let external = IcePolicy::from_configuration(Configuration {
        mode: TurnMode::External,
        ..configuration()
    })
    .unwrap();
    assert_eq!(external.with_embedded_relay_alias(&sdp), sdp);
}

// Paired vectors are also checked directly against app.chat.webrtc in Python.
// A child test executable supplies real process settings without mutating its
// parent's environment or letting installation settings reach the vectors.
const DEPLOYMENT_VECTOR: &str = "GALARIS_TEST_ICE_DEPLOYMENT_VECTOR";

#[test]
fn deployment_environment_vectors() {
    let vectors: [(&str, &[(&str, &str)]); 5] = [
        ("defaults", &[]),
        (
            "embedded_ipv6",
            &[
                ("APP_HOST", "https://[2001:db8::1]:8443/path"),
                ("WEBRTC_TURN_HOST", " AuTo "),
                ("WEBRTC_TURN_PORT", "3479"),
                ("WEBRTC_TURN_RELAY_IP", "192.0.2.7"),
                ("WEBRTC_TURN_RELAY_IP_RESOLVED", "2001:db8::7"),
                ("WEBRTC_TURN_SHARED_SECRET", " synthetic-turn-key "),
                ("WEBRTC_TURN_TTL_SECONDS", "60"),
            ],
        ),
        (
            "external_tls",
            &[
                ("APP_ENV", "DEV"),
                ("WEBRTC_TURN_MODE", "external"),
                (
                    "WEBRTC_ICE_URLS",
                    " TURNS:relay.invalid:5349?transport=tcp , stun:direct.invalid, TURNS:relay.invalid:5349?transport=tcp ",
                ),
                ("WEBRTC_TURN_SHARED_SECRET", "synthetic-turn-key"),
                ("WEBRTC_TURN_TTL_SECONDS", "86400"),
            ],
        ),
        (
            "external_dev",
            &[
                ("APP_ENV", "dev"),
                ("WEBRTC_TURN_MODE", "external"),
                ("WEBRTC_ICE_URLS", "stun:[2001:db8::17]"),
            ],
        ),
        (
            "disabled",
            &[
                ("APP_ENV", "dev"),
                ("WEBRTC_TURN_MODE", "disabled"),
                ("WEBRTC_ICE_URLS", "not-an-ice-url"),
                ("WEBRTC_TURN_RELAY_IP_RESOLVED", "not-an-address"),
                ("WEBRTC_TURN_SHARED_SECRET", "unused-synthetic-key"),
            ],
        ),
    ];
    let executable = std::env::current_exe().unwrap();
    for (vector, environment) in vectors {
        let output = std::process::Command::new(&executable)
            .args([
                "--exact",
                "browser_call_ice::tests::deployment_environment_vector_child",
                "--nocapture",
            ])
            .env_clear()
            .env(DEPLOYMENT_VECTOR, vector)
            .envs(environment.iter().copied())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "vector {vector}: {stdout} {}",
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

#[test]
fn deployment_environment_vector_child() {
    let Ok(vector) = std::env::var(DEPLOYMENT_VECTOR) else {
        return;
    };
    let deployment = IceDeployment::from_environment().unwrap();
    let parsed = deployment.policy_input();
    let mode = match parsed.mode {
        DeploymentMode::Embedded => TurnMode::Embedded,
        DeploymentMode::External => TurnMode::External,
        DeploymentMode::Disabled => TurnMode::Disabled,
    };
    let policy = IcePolicy::from_configuration(Configuration {
        application_env: parsed.application_env,
        application_host: parsed.application_host,
        mode,
        configured_urls: parsed.configured_urls,
        turn_host: parsed.turn_host,
        turn_port: parsed.turn_port,
        relay_ip: parsed.relay_ip,
        secret: parsed.secret,
        ttl_seconds: parsed.ttl_seconds,
    })
    .unwrap();
    let (public, backend, availability, credential): (
        &[&str],
        &[&str],
        bool,
        Option<(&str, &str)>,
    ) = match vector.as_str() {
        "defaults" => (
            &["stun:localhost:3479"],
            &["stun:host.docker.internal:3479"],
            false,
            None,
        ),
        "embedded_ipv6" => (
            &[
                "stun:[2001:db8::1]:3479",
                "turn:[2001:db8::1]:3479?transport=udp",
                "turn:[2001:db8::1]:3479?transport=tcp",
                "stun:[2001:db8::7]:3479",
                "turn:[2001:db8::7]:3479?transport=udp",
                "turn:[2001:db8::7]:3479?transport=tcp",
            ],
            &[
                "stun:host.docker.internal:3479",
                "turn:host.docker.internal:3479?transport=udp",
                "turn:host.docker.internal:3479?transport=tcp",
            ],
            true,
            Some(("1060:galaris:user:17", "PuAenwWLkFpOxv7ueHZMUIyxDxw=")),
        ),
        "external_tls" => {
            const URLS: &[&str] = &[
                "TURNS:relay.invalid:5349?transport=tcp",
                "stun:direct.invalid",
            ];
            (
                URLS,
                URLS,
                true,
                Some(("87400:galaris:user:17", "eUTfgYzGYIUs14i+Z17WYIssb0U=")),
            )
        }
        "external_dev" => (
            &["stun:[2001:db8::17]"],
            &["stun:[2001:db8::17]"],
            true,
            None,
        ),
        "disabled" => (&[], &[], false, None),
        _ => panic!("unknown test vector"),
    };
    assert_eq!(policy.network_available(), availability);
    let browser = policy.for_browser(17, 1000).unwrap();
    let peer = policy.for_peer(17, 1000).unwrap();
    for (servers, expected) in [(&browser, public), (&peer, backend)] {
        assert!(
            servers
                .iter()
                .map(|server| server.urls[0].as_str())
                .eq(expected.iter().copied())
        );
        for server in servers {
            let expected = if super::turn(&server.urls[0]) {
                credential
            } else {
                None
            };
            assert!(server.username.as_deref().zip(server.credential.as_deref()) == expected);
            assert_eq!(server.username.is_some(), expected.is_some());
            assert_eq!(server.credential.is_some(), expected.is_some());
        }
    }
    // The test runner has no external interfaces by design. A development
    // vector is enough to prove the complete transport adapter without a dial.
    if vector == "external_dev" {
        let transport = deployment
            .peer_configuration(
                peer.into_iter()
                    .flat_map(|group| {
                        group.urls.into_iter().map(move |url| Server {
                            url,
                            username: group.username.clone(),
                            credential: group.credential.clone(),
                        })
                    })
                    .collect(),
            )
            .unwrap();
        assert!(!transport.require_relay && !transport.ice.has_relay());
    }
    if vector == "embedded_ipv6" {
        let public = "a=candidate:relay 1 UDP 2122260223 2001:db8::2 55950 typ relay";
        let alias = "a=candidate:15e0ada5a9b2c1397a1acf9b471d424a 1 UDP 2122260223 2001:db8::7 55950 typ relay";
        let answer = policy.with_embedded_relay_alias(&format!("v=0\r\n{public}\r\n"));
        // Priorities and candidate set agree with Python. The current Chat
        // helper emits public first; the legacy Python emits alias first.
        assert!(answer.lines().eq(["v=0", public, alias]));
        assert!(policy.admits_answer(&answer));
        assert!(policy.with_embedded_relay_alias(&answer) == answer);
    }
}
