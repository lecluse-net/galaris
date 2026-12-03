//! Production environment adapter for the existing browser-call ICE policy.
//!
//! Chat owns the browser projection and coturn credentials. Voice maps the
//! same inputs to the transport's local interfaces and ordered server plan.

use std::{
    env::{self, VarError},
    fmt,
    net::{IpAddr, SocketAddr, UdpSocket},
};

use rtc::{ice::url::Url, shared::ifaces};

use crate::{
    rtc_ice::{IcePlan, Server, check_interfaces},
    rtc_peer::{Configuration, LocalRoutes},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TurnMode {
    Embedded,
    External,
    Disabled,
}

pub struct IceDeployment {
    application_env: String,
    application_host: String,
    mode: TurnMode,
    configured_urls: String,
    turn_host: String,
    turn_port: u16,
    relay_ip: Option<IpAddr>,
    secret: String,
    ttl_seconds: u32,
}

/// No Debug or serialization: the shared secret is only for policy signing.
pub struct PolicyInput<'a> {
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

/// Every public error is constant; none includes credentials or env values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeploymentError {
    Encoding,
    Mode,
    Port,
    Lifetime,
    Host,
    RelayAddress,
    ServerUri,
    NetworkUnavailable,
    Interfaces,
}

impl fmt::Display for DeploymentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Encoding => "ICE deployment setting is not UTF-8",
            Self::Mode => "invalid TURN deployment mode",
            Self::Port => "invalid TURN deployment port",
            Self::Lifetime => "invalid TURN credential lifetime",
            Self::Host => "invalid TURN deployment host",
            Self::RelayAddress => "invalid resolved TURN relay address",
            Self::ServerUri => "invalid ICE deployment server URI",
            Self::NetworkUnavailable => "browser call network is unavailable",
            Self::Interfaces => "no usable browser peer interface plan",
        })
    }
}

impl std::error::Error for DeploymentError {}

impl IceDeployment {
    pub fn from_environment() -> Result<Self, DeploymentError> {
        Self::from_lookup(|key| env::var(key))
    }

    fn from_lookup(
        mut lookup: impl FnMut(&str) -> Result<String, VarError>,
    ) -> Result<Self, DeploymentError> {
        let mut read = |key, default: &str| match lookup(key) {
            Ok(value) => Ok(value),
            Err(VarError::NotPresent) => Ok(default.to_owned()),
            Err(VarError::NotUnicode(_)) => Err(DeploymentError::Encoding),
        };
        let application_env = read("APP_ENV", "prod")?;
        let application_host = read("APP_HOST", "http://localhost:8484")?;
        let mode = match read("WEBRTC_TURN_MODE", "embedded")?.as_str() {
            "embedded" => TurnMode::Embedded,
            "external" => TurnMode::External,
            "disabled" => TurnMode::Disabled,
            _ => return Err(DeploymentError::Mode),
        };
        let turn_port = read("WEBRTC_TURN_PORT", "3479")?
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or(DeploymentError::Port)?;
        let ttl_seconds = read("WEBRTC_TURN_TTL_SECONDS", "3600")?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|ttl| (60..=86_400).contains(ttl))
            .ok_or(DeploymentError::Lifetime)?;
        let configured_urls = read("WEBRTC_ICE_URLS", "")?;
        let turn_host = read("WEBRTC_TURN_HOST", "auto")?;
        let secret = read("WEBRTC_TURN_SHARED_SECRET", "")?;
        let relay_ip = if mode == TurnMode::Embedded {
            // WEBRTC_TURN_RELAY_IP is deployer input. Only the resolved
            // value propagated by the deployment enters signalling.
            let resolved = read("WEBRTC_TURN_RELAY_IP_RESOLVED", "")?;
            if resolved.trim().is_empty() {
                None
            } else {
                Some(
                    resolved
                        .trim()
                        .parse::<IpAddr>()
                        .ok()
                        .filter(|ip| valid_relay_ip(*ip))
                        .ok_or(DeploymentError::RelayAddress)?,
                )
            }
        } else {
            None
        };
        if mode != TurnMode::Disabled {
            if configured_urls.trim().is_empty() {
                if mode == TurnMode::Embedded
                    && !turn_host.trim().eq_ignore_ascii_case("auto")
                    && !turn_host.trim().is_empty()
                    && !valid_host(turn_host.trim())
                {
                    return Err(DeploymentError::Host);
                }
            } else {
                for uri in configured_urls
                    .split(',')
                    .map(str::trim)
                    .filter(|uri| !uri.is_empty())
                {
                    normalized_server_uri(uri)?;
                }
            }
        }
        Ok(Self {
            application_env,
            application_host,
            mode,
            configured_urls,
            turn_host,
            turn_port,
            relay_ip,
            secret,
            ttl_seconds,
        })
    }

    pub fn policy_input(&self) -> PolicyInput<'_> {
        PolicyInput {
            application_env: &self.application_env,
            application_host: self.application_host.trim(),
            mode: self.mode,
            configured_urls: &self.configured_urls,
            turn_host: &self.turn_host,
            turn_port: self.turn_port,
            relay_ip: self.relay_ip,
            secret: &self.secret,
            ttl_seconds: self.ttl_seconds,
        }
    }

    /// The caller passes the existing ICE policy's server list for the
    /// authenticated subject. Neither interface enumeration nor bind probes
    /// send packets. The actual peer retains the transport and relay checks.
    pub fn peer_configuration(
        &self,
        ordered: Vec<Server>,
    ) -> Result<Configuration, DeploymentError> {
        self.peer_with_interfaces(ordered, || {
            let interfaces = ifaces::ifaces().map_err(|_| DeploymentError::Interfaces)?;
            Ok(interfaces
                .into_iter()
                .filter_map(|interface| interface.addr))
        })
    }

    fn peer_with_interfaces<I: IntoIterator<Item = SocketAddr>>(
        &self,
        mut ordered: Vec<Server>,
        discover: impl FnOnce() -> Result<I, DeploymentError>,
    ) -> Result<Configuration, DeploymentError> {
        if self.mode == TurnMode::Disabled || ordered.is_empty() {
            return Err(DeploymentError::NetworkUnavailable);
        }
        for server in &mut ordered {
            server.url = normalized_server_uri(&server.url)?;
        }
        let ice = IcePlan::from_ordered_servers(ordered).map_err(|_| DeploymentError::ServerUri)?;
        let development = self.application_env == "dev";
        if (!development || self.mode == TurnMode::Embedded) && !ice.has_relay() {
            return Err(DeploymentError::NetworkUnavailable);
        }
        let interfaces = bindable_interfaces(discover()?, development);
        check_interfaces(&interfaces).map_err(|_| DeploymentError::Interfaces)?;
        Ok(Configuration {
            interfaces,
            ice,
            routes: LocalRoutes::All,
            require_relay: !development,
        })
    }
}

fn valid_relay_ip(ip: IpAddr) -> bool {
    !ip.is_unspecified() && !ip.is_multicast() && !ip.is_loopback()
}

fn valid_host(input: &str) -> bool {
    let host = input
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(input);
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn normalized_server_uri(uri: &str) -> Result<String, DeploymentError> {
    let (scheme, address) = uri.split_once(':').ok_or(DeploymentError::ServerUri)?;
    if address.is_empty()
        || address.contains(['@', '/', '\\', '#', '%'])
        || address.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(DeploymentError::ServerUri);
    }
    // The historical browser projection preserves spelling. The transport
    // parser receives a lowercase scheme (schemes are case-insensitive).
    let normalized = format!("{}:{address}", scheme.to_ascii_lowercase());
    let url = Url::parse_url(&normalized).map_err(|_| DeploymentError::ServerUri)?;
    if url.port == 0 {
        return Err(DeploymentError::ServerUri);
    }
    Ok(normalized)
}

fn bindable_interfaces(
    addresses: impl IntoIterator<Item = SocketAddr>,
    development: bool,
) -> Vec<IpAddr> {
    let mut direct = Vec::new();
    let mut loopback = Vec::new();
    for address in addresses {
        let ip = address.ip();
        if ip.is_unspecified()
            || ip.is_multicast()
            || matches!(address, SocketAddr::V6(v6) if v6.scope_id() != 0 || v6.ip().is_unicast_link_local())
        {
            continue;
        }
        let target = if ip.is_loopback() {
            if !development {
                continue;
            }
            &mut loopback
        } else {
            &mut direct
        };
        if !target.contains(&ip) && UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok() {
            target.push(ip);
        }
    }
    if development && direct.is_empty() {
        loopback
    } else {
        direct
    }
}

#[cfg(test)]
#[path = "ice_deployment_tests.rs"]
mod tests;
