//! Browser and backend share TURN credentials, but reach the embedded relay
//! using different addresses. Production requires a real relay in the answer.
use super::super::recipients_router::calls::relay::{IceServer, Relay};
use super::{ApiError, StatusCode, transport};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(super) struct Network {
    browser: Relay,
    backend: Relay,
    alias: Option<String>,
    dev: bool,
}

impl Network {
    pub(super) fn configured(get: impl Fn(&str, &str) -> String) -> Self {
        let embedded = get("WEBRTC_TURN_MODE", "embedded") == "embedded";
        let browser = Relay::configured(&get);
        let mut backend = Relay::configured(|key, fallback| match key {
            "WEBRTC_TURN_HOST" if embedded => "host.docker.internal".into(),
            "WEBRTC_TURN_RELAY_IP_RESOLVED" if embedded => String::new(),
            _ => get(key, fallback),
        });
        let alias = get("WEBRTC_TURN_RELAY_IP_RESOLVED", "")
            .trim()
            .parse::<std::net::IpAddr>()
            .ok()
            .filter(|_| embedded)
            .map(|ip| ip.to_string());
        let dev = get("APP_ENV", "prod") == "dev";
        // A TCP/TLS-only server still works for the browser, but cannot
        // supply the relay candidate required in a native production answer.
        if !dev && !backend.urls.iter().any(|url| transport::supports_turn(url)) {
            backend.available = false;
        }
        Self {
            browser,
            backend,
            alias,
            dev,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.browser.available && self.backend.available
    }

    pub(super) fn servers(&self, user: i32) -> Vec<IceServer> {
        self.browser.servers(user, chrono::Utc::now().timestamp())
    }

    pub(super) fn backend(&self, subject: &str) -> Vec<transport::IceServer> {
        self.backend
            .servers_for(subject, chrono::Utc::now().timestamp())
            .into_iter()
            .map(|s| transport::IceServer {
                urls: s.urls.to_vec(),
                username: s.username,
                credential: s.credential,
            })
            .collect()
    }

    pub(super) fn answer(&self, sdp: String) -> Result<String, ApiError> {
        if !self.dev
            && !sdp.lines().any(|line| {
                line.starts_with("a=candidate:")
                    && line
                        .split_ascii_whitespace()
                        .skip(6)
                        .take(2)
                        .eq(["typ", "relay"])
            })
        {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "The voice relay is temporarily unavailable.",
            ));
        }
        let Some(ip) = &self.alias else {
            return Ok(sdp);
        };
        let separator = if sdp.contains("\r\n") { "\r\n" } else { "\n" };
        let mut lines = Vec::new();
        let mut known: HashSet<_> = sdp.lines().map(str::to_owned).collect();
        for line in sdp.lines() {
            if line.starts_with("a=candidate:") {
                let mut fields: Vec<_> = line.split_ascii_whitespace().collect();
                if fields.len() >= 8
                    && fields[2].eq_ignore_ascii_case("udp")
                    && fields[4] != ip.as_str()
                    && fields[6].eq_ignore_ascii_case("typ")
                    && fields[7].eq_ignore_ascii_case("relay")
                {
                    let foundation = fields[0].trim_start_matches("a=candidate:");
                    let hash = hex::encode(Sha256::digest(format!("{foundation}:{ip}")));
                    let label = format!("a=candidate:{}", &hash[..32]);
                    fields[0] = &label;
                    fields[4] = ip;
                    let alias = fields.join(" ");
                    if known.insert(alias.clone()) {
                        lines.push(alias)
                    }
                }
            }
            lines.push(line.to_owned());
        }
        if sdp.ends_with('\n') {
            lines.push(String::new())
        }
        Ok(lines.join(separator))
    }
}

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
