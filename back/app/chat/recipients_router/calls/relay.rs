use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha1::Sha1;

#[derive(Default)]
pub(in crate::app::chat) struct Relay {
    pub(in crate::app::chat) urls: Vec<String>,
    key: Option<Hmac<Sha1>>,
    ttl: i64,
    pub(in crate::app::chat) available: bool,
}

#[derive(Serialize)]
pub(in crate::app::chat) struct IceServer {
    pub(in crate::app::chat) urls: [String; 1],
    pub(in crate::app::chat) username: Option<String>,
    pub(in crate::app::chat) credential: Option<String>,
}

fn turn(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("turn") || scheme.eq_ignore_ascii_case("turns")
    })
}

impl Relay {
    pub(in crate::app::chat) fn configured(get: impl Fn(&str, &str) -> String) -> Self {
        let mode = get("WEBRTC_TURN_MODE", "embedded");
        if !matches!(mode.as_str(), "embedded" | "external") {
            return Self::default();
        }
        let Ok(ttl @ 1..) = get("WEBRTC_TURN_TTL_SECONDS", "3600").trim().parse::<i64>()
        else {
            return Self::default();
        };
        let configured = get("WEBRTC_ICE_URLS", "");
        let mut urls = Vec::new();
        if configured.trim().is_empty() && mode == "embedded" {
            let Ok(port @ 1..) = get("WEBRTC_TURN_PORT", "3479").trim().parse::<u16>() else {
                return Self::default();
            };
            let mut host = get("WEBRTC_TURN_HOST", "auto").trim().to_owned();
            if host.eq_ignore_ascii_case("auto") {
                host = url::Url::parse(&get("APP_HOST", "http://localhost:8484"))
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_default();
            }
            let relay = get("WEBRTC_TURN_RELAY_IP_RESOLVED", "");
            for value in [host.as_str(), relay.trim()] {
                if value.is_empty() {
                    continue;
                }
                let host = if value.contains(':') && !value.starts_with('[') {
                    format!("[{value}]")
                } else {
                    value.to_owned()
                };
                for url in [
                    format!("stun:{host}:{port}"),
                    format!("turn:{host}:{port}?transport=udp"),
                    format!("turn:{host}:{port}?transport=tcp"),
                ] {
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
            }
        } else {
            for url in configured
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let Some((scheme, address)) = url.split_once(':') else {
                    return Self::default();
                };
                if address.trim().is_empty()
                    || !(turn(url)
                        || scheme.eq_ignore_ascii_case("stun")
                        || scheme.eq_ignore_ascii_case("stuns"))
                {
                    return Self::default();
                }
                if !urls.iter().any(|entry| entry == url) {
                    urls.push(url.to_owned());
                }
            }
        }
        let secret = get("WEBRTC_TURN_SHARED_SECRET", "");
        let key = if secret.is_empty() {
            None
        } else {
            Hmac::<Sha1>::new_from_slice(secret.as_bytes()).ok()
        };
        let available = if mode == "external" && get("APP_ENV", "prod") == "dev" {
            !urls.is_empty()
        } else {
            key.is_some() && urls.iter().any(|url| turn(url))
        };
        Self {
            urls,
            key,
            ttl,
            available,
        }
    }

    pub(in crate::app::chat) fn servers(&self, user: i32, now: i64) -> Vec<IceServer> {
        self.servers_for(&format!("user:{user}"), now)
    }

    pub(in crate::app::chat) fn servers_for(&self, subject: &str, now: i64) -> Vec<IceServer> {
        if !self.available {
            return Vec::new();
        }
        let username = format!("{}:galaris:{subject}", now.saturating_add(self.ttl));
        let credential = self.key.clone().map(|mut signer| {
            signer.update(username.as_bytes());
            STANDARD.encode(signer.finalize().into_bytes())
        });
        self.urls
            .iter()
            .filter_map(|url| {
                let authenticated = turn(url);
                if authenticated && credential.is_none() {
                    return None;
                }
                Some(IceServer {
                    urls: [url.clone()],
                    username: authenticated.then(|| username.clone()),
                    credential: if authenticated {
                        credential.clone()
                    } else {
                        None
                    },
                })
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "../../tests/recipients_router/calls/relay/mod.rs"]
mod tests;
