//! Evaluate every address pinned by the executor. Never resolve a second time.
use std::net::IpAddr;
use url::{Host, Url};

pub(super) struct Destination {
    pub(super) origin: String,
    host: String,
    port: u16,
    addresses: Vec<IpAddr>,
    pub(super) local: bool,
}

fn domain(name: &str) -> Option<String> {
    let name = idna::domain_to_ascii(name.trim_end_matches('.'))
        .ok()?
        .to_ascii_lowercase();
    name.split('.')
        .all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
        .then_some(name)
}

// Preserve Python 3.14 ipaddress.is_global exclusions and exceptions. Browser
// additionally requires local permission for every multicast destination.
fn local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_documentation()
                || a == 0
                || a >= 240
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0 && !matches!(d, 9 | 10))
                || (a == 198 && matches!(b, 18 | 19))
        }
        IpAddr::V6(ip) => {
            let [a, b, c, d, e, f, g, h] = ip.segments();
            ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || (a, b, c) == (0x64, 0xff9b, 1)
                || (a, b, c, d) == (0x100, 0, 0, 0)
                || a == 0x2002
                || (a, b) == (0x2001, 0xdb8)
                || (a == 0x3fff && b < 0x1000)
                || (a == 0x2001
                    && b < 0x200
                    && !matches!(b, 3 | 0x20..=0x3f)
                    && (b, c) != (4, 0x112)
                    && !(b == 1 && (c, d, e, f, g) == (0, 0, 0, 0, 0) && matches!(h, 1 | 2)))
        }
    }
}

impl Destination {
    pub(super) fn parse(raw: &str, addresses: &[String]) -> Option<Self> {
        let authority = raw.split_once("://")?.1.split(['/', '?', '#']).next()?;
        if authority.contains(['@', '%', '\\']) || authority.is_empty() {
            return None;
        }
        let url = Url::parse(raw).ok()?;
        let scheme = match url.scheme() {
            "http" | "ws" => "http",
            "https" | "wss" => "https",
            _ => return None,
        };
        let port = url.port_or_known_default().filter(|p| *p != 0)?;
        let host = match url.host()? {
            Host::Domain(name) => domain(name)?,
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => ip.to_string(),
        };
        let authority = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let addresses = addresses
            .iter()
            .map(|s| s.parse::<IpAddr>().ok().map(|ip| ip.to_canonical()))
            .collect::<Option<Vec<_>>>()?;
        let local = addresses.iter().copied().any(local);
        Some(Self {
            origin: format!("{scheme}://{authority}:{port}"),
            host,
            port,
            addresses,
            local,
        })
    }

    pub(super) fn accepts(&self, raw: &str, allowlist: bool) -> Option<bool> {
        let mut matches = vec![false; self.addresses.len()];
        for rule in words(raw) {
            let (target, port) = if let Some(bracketed) = rule.strip_prefix('[') {
                let (ip, rest) = bracketed.split_once(']')?;
                (
                    ip,
                    if rest.is_empty() {
                        None
                    } else {
                        Some(rest.strip_prefix(':')?)
                    },
                )
            } else if rule.matches(':').count() == 1 {
                let (name, port) = rule.split_once(':')?;
                (name, Some(port))
            } else {
                (rule, None)
            };
            let relevant = match port {
                Some(port) => port.parse::<u16>().ok().filter(|p| *p > 0)? == self.port,
                None => true,
            };
            let (address, prefix) = target
                .split_once('/')
                .map_or((target, None), |(a, p)| (a, Some(p)));
            if let Ok(ip) = address.parse::<IpAddr>() {
                let bits = if ip.is_ipv4() { 32 } else { 128 };
                let prefix = match prefix {
                    Some(p) => p.parse::<u32>().ok().filter(|n| *n <= bits)?,
                    None => bits,
                };
                for (candidate, matched) in self.addresses.iter().zip(&mut matches) {
                    let common = match (ip, *candidate) {
                        (IpAddr::V4(a), IpAddr::V4(b)) => {
                            (u32::from(a) ^ u32::from(b)).leading_zeros()
                        }
                        (IpAddr::V6(a), IpAddr::V6(b)) => {
                            (u128::from(a) ^ u128::from(b)).leading_zeros()
                        }
                        _ => continue,
                    };
                    *matched |= relevant && common >= prefix;
                }
            } else {
                let matched = if let Some(suffix) = target.strip_prefix("*.") {
                    self.host.ends_with(&format!(".{}", domain(suffix)?))
                } else {
                    self.host == domain(target)?
                };
                if matched && relevant {
                    matches.fill(true);
                }
            }
        }
        Some(matches.into_iter().all(|m| m == allowlist))
    }
}

pub(super) fn words(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_address_must_pass_even_when_another_one_matches() {
        let destination = Destination::parse(
            "wss://A.Example.com./room",
            &["93.184.215.14".into(), "::ffff:192.168.1.2".into()],
        )
        .unwrap();
        assert_eq!(destination.origin, "https://a.example.com:443");
        assert!(destination.local);
        assert_eq!(destination.accepts("93.184.215.0/24", true), Some(false));
        assert_eq!(
            destination.accepts("93.184.215.0/24,192.168.0.0/16", true),
            Some(true)
        );
        assert_eq!(destination.accepts("192.168.0.0/16", false), Some(false));
        assert_eq!(destination.accepts("*.example.com:443", true), Some(true));
        assert_eq!(destination.accepts("*.example.com:80", true), Some(false));
        assert_eq!(destination.accepts("*.example.com, bad:port", true), None);
        assert!(Destination::parse("https://user@a.example.com", &[]).is_none());
        let mut policy = "irrelevant.example.test,".repeat(1_000);
        policy.push_str("192.168.0.0/16");
        assert_eq!(destination.accepts(&policy, false), Some(false));
        assert_eq!(destination.accepts(&policy, true), Some(false));
        policy.push_str(",93.184.215.0/24");
        assert_eq!(destination.accepts(&policy, true), Some(true));
        policy.push_str(",invalid:port");
        assert_eq!(destination.accepts(&policy, true), None);
    }
}
