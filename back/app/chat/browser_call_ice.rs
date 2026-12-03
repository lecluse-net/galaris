//! WebRTC deployment policy shared by signalling and its future Rust peer.
//! It signs existing coturn REST credentials and never makes network requests.

use std::{fmt::Write as _, net::IpAddr};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{digest, hmac};
use serde::Serialize;
use url::Url;

const EMBEDDED_PEER_HOST: &str = "host.docker.internal";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnMode {
    Embedded,
    External,
    Disabled,
}

pub struct Configuration<'a> {
    pub application_env: &'a str,
    pub application_host: &'a str,
    pub mode: TurnMode,
    pub configured_urls: &'a str,
    pub turn_host: &'a str,
    pub turn_port: u16,
    pub relay_ip: Option<IpAddr>,
    pub secret: &'a str,
    pub ttl_seconds: u32,
}

#[derive(Serialize, PartialEq, Eq)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

pub struct IcePolicy {
    mode: TurnMode,
    development: bool,
    browser: Vec<String>,
    peer: Vec<String>,
    relay_ip: Option<IpAddr>,
    key: Option<hmac::Key>,
    ttl_seconds: u32,
}

fn scheme(url: &str) -> Option<&str> {
    url.split_once(':')
        .and_then(|(scheme, address)| (!address.trim().is_empty()).then_some(scheme))
}

fn stun(url: &str) -> bool {
    scheme(url).is_some_and(|kind| {
        ["stun", "stuns"]
            .iter()
            .any(|item| kind.eq_ignore_ascii_case(item))
    })
}

fn turn(url: &str) -> bool {
    scheme(url).is_some_and(|kind| {
        ["turn", "turns"]
            .iter()
            .any(|item| kind.eq_ignore_ascii_case(item))
    })
}

fn append_urls(urls: &mut Vec<String>, host: &str, port: u16) {
    if host.is_empty() {
        return;
    }
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let locator = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    for url in [
        format!("stun:{locator}"),
        format!("turn:{locator}?transport=udp"),
        format!("turn:{locator}?transport=tcp"),
    ] {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
}

impl IcePolicy {
    pub fn from_configuration(config: Configuration<'_>) -> Result<Self, &'static str> {
        if config.turn_port == 0 || !(60..=86_400).contains(&config.ttl_seconds) {
            return Err("Invalid TURN port or credential lifetime");
        }
        let mut browser = Vec::new();
        let mut peer = Vec::new();
        if config.mode != TurnMode::Disabled {
            let explicit = config.configured_urls.trim();
            if explicit.is_empty() {
                if config.mode == TurnMode::Embedded {
                    let derived_host = if config.turn_host.trim().eq_ignore_ascii_case("auto") {
                        Url::parse(config.application_host)
                            .ok()
                            .and_then(|url| url.host_str().map(str::to_owned))
                    } else {
                        Some(config.turn_host.trim().to_owned())
                    };
                    if let Some(host) = derived_host {
                        append_urls(&mut browser, &host, config.turn_port);
                    }
                    if let Some(ip) = config.relay_ip {
                        append_urls(&mut browser, &ip.to_string(), config.turn_port);
                    }
                    append_urls(&mut peer, EMBEDDED_PEER_HOST, config.turn_port);
                }
            } else {
                for url in explicit
                    .split(',')
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                {
                    if !(stun(url) || turn(url))
                        || url.chars().any(|c| c.is_control() || c.is_whitespace())
                    {
                        return Err("Unsupported WebRTC ICE server URL");
                    }
                    if !browser.iter().any(|known| known == url) {
                        browser.push(url.to_owned());
                    }
                }
                peer.clone_from(&browser);
            }
        }
        Ok(Self {
            mode: config.mode,
            development: config.application_env == "dev",
            browser,
            peer,
            relay_ip: config.relay_ip,
            ttl_seconds: config.ttl_seconds,
            key: (!config.secret.is_empty()).then(|| {
                hmac::Key::new(
                    hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                    config.secret.as_bytes(),
                )
            }),
        })
    }

    /// Deployment readiness only. A real peer, engine and authorized room are
    /// also required before exposing a browser-call availability response.
    pub fn network_available(&self) -> bool {
        if self.mode == TurnMode::Embedded || !self.development {
            self.key.is_some() && self.browser.iter().any(|url| turn(url))
        } else {
            !self.browser.is_empty()
        }
    }

    fn servers(
        &self,
        urls: &[String],
        user: i32,
        now: u64,
    ) -> Result<Vec<IceServer>, &'static str> {
        if user <= 0 {
            return Err("Invalid TURN subject");
        }
        let expires_at = now
            .checked_add(self.ttl_seconds.into())
            .ok_or("Invalid TURN expiry")?;
        let credentials = self.key.as_ref().map(|key| {
            let username = format!("{expires_at}:galaris:user:{user}");
            let credential = STANDARD.encode(hmac::sign(key, username.as_bytes()).as_ref());
            (username, credential)
        });
        Ok(urls
            .iter()
            .filter_map(|url| {
                if stun(url) {
                    return Some(IceServer {
                        urls: vec![url.clone()],
                        username: None,
                        credential: None,
                    });
                }
                let (username, credential) = credentials.as_ref()?;
                Some(IceServer {
                    urls: vec![url.clone()],
                    username: Some(username.clone()),
                    credential: Some(credential.clone()),
                })
            })
            .collect())
    }

    pub fn for_browser(&self, user: i32, now: u64) -> Result<Vec<IceServer>, &'static str> {
        self.servers(&self.browser, user, now)
    }

    pub fn for_peer(&self, user: i32, now: u64) -> Result<Vec<IceServer>, &'static str> {
        self.servers(&self.peer, user, now)
    }

    pub fn admits_answer(&self, sdp: &str) -> bool {
        self.development || sdp.lines().any(|line| relay_line(line).is_some())
    }

    /// Preserve the real advertised candidate and add its LAN alias for
    /// embedded UDP TURN only, exactly once. No probing or ICE is done here.
    pub fn with_embedded_relay_alias(&self, sdp: &str) -> String {
        let Some(relay) = self.relay_ip.filter(|_| self.mode == TurnMode::Embedded) else {
            return sdp.to_owned();
        };
        let relay = relay.to_string();
        let lines: Vec<_> = sdp.lines().collect();
        let mut expanded = Vec::<String>::new();
        let mut changed = false;
        for line in &lines {
            expanded.push((*line).to_owned());
            if let Some(mut fields) = relay_line(line)
                && fields[2].eq_ignore_ascii_case("udp")
                && fields[4] != relay
            {
                let old_foundation = fields[0].strip_prefix("a=candidate:").unwrap_or_default();
                let digest = digest::digest(
                    &digest::SHA256,
                    format!("{old_foundation}:{relay}").as_bytes(),
                );
                let mut alias = "a=candidate:".to_owned();
                for byte in &digest.as_ref()[..16] {
                    write!(alias, "{byte:02x}").expect("writing a String cannot fail");
                }
                fields[0] = &alias;
                fields[4] = &relay;
                let alias = fields.join(" ");
                if !lines.contains(&alias.as_str()) && !expanded.contains(&alias) {
                    expanded.push(alias);
                    changed = true;
                }
            }
        }
        if !changed {
            return sdp.to_owned();
        }
        let separator = if sdp.contains("\r\n") { "\r\n" } else { "\n" };
        let mut result = expanded.join(separator);
        if sdp.ends_with('\n') {
            result.push_str(separator);
        }
        result
    }
}

fn relay_line(line: &str) -> Option<Vec<&str>> {
    if !line.starts_with("a=candidate:") {
        return None;
    }
    let fields: Vec<_> = line.split_ascii_whitespace().collect();
    (fields.len() >= 8
        && fields[6] == "typ"
        && fields[7] == "relay"
        && fields[0].len() > "a=candidate:".len()
        && fields[4].parse::<IpAddr>().is_ok()
        && fields[5].parse::<u16>().is_ok_and(|port| port != 0))
    .then_some(fields)
}

#[cfg(test)]
#[path = "browser_call_ice_tests.rs"]
mod tests;
