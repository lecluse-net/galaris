//! Bounded HTTPS for Agenda providers, with per-hop DNS validation and pinning.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use super::monitor::{Event, report};
use reqwest::{
    Client, Method, StatusCode,
    header::{self, HeaderMap},
    redirect::Policy,
};
use tokio::{net::lookup_host, time::timeout};
use url::Url;

#[cfg(test)]
pub(crate) mod fixture;

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const CONNECT: Duration = Duration::from_secs(10);
const RESOURCE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(crate) enum Authorization<'a> {
    None,
    Basic {
        username: &'a str,
        password: Option<&'a str>,
    },
    Bearer(&'a str),
}

pub(crate) struct Request<'a> {
    pub(crate) method: Method,
    pub(crate) url: &'a Url,
    pub(crate) auth: Authorization<'a>,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Option<&'a [u8]>,
    pub(crate) accept_status: &'a [StatusCode],
    pub(crate) allow_redirects: bool,
    pub(crate) icloud: bool,
}

pub(crate) struct Response {
    pub(crate) content: Vec<u8>,
    pub(crate) final_url: Url,
    pub(crate) headers: HeaderMap,
    pub(crate) status: StatusCode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    InvalidUrl,
    Dns,
    DisallowedAddress,
    Redirect,
    Size,
    Connect,
    Transfer,
    Http(StatusCode),
}

pub(crate) fn parse_https(value: &str) -> Result<Url, Error> {
    let parsed = Url::parse(value.trim()).map_err(|_| Error::InvalidUrl)?;
    if parsed.scheme() != "https"
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed.port() == Some(0)
    {
        return Err(Error::InvalidUrl);
    }
    Ok(parsed)
}

pub(crate) fn same_origin(base: &Url, target: &Url, icloud: bool) -> bool {
    fn apple_shard(url: &Url) -> bool {
        if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        host == "caldav.icloud.com"
            || host
                .strip_prefix('p')
                .and_then(|host| host.strip_suffix("-caldav.icloud.com"))
                .is_some_and(|shard| {
                    !shard.is_empty() && shard.bytes().all(|value| value.is_ascii_digit())
                })
    }
    base.scheme() == "https"
        && target.scheme() == "https"
        && (base.origin() == target.origin()
            || (icloud && apple_shard(base) && apple_shard(target)))
}

fn is_allowed(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => allowed_v4(address),
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or_else(|| allowed_v6(address), allowed_v4),
    }
}

fn allowed_v4(address: Ipv4Addr) -> bool {
    // Explicit RFC1918 allowance matches the existing enterprise CalDAV path.
    // It does not extend to loopback, link-local, CGNAT or multicast addresses.
    let [a, b, c, _] = address.octets();
    match (a, b, c) {
        (0 | 127 | 224..=255, _, _)
        | (100, 64..=127, _)
        | (169, 254, _)
        | (192, 0, 0 | 2)
        | (192, 88, 99)
        | (198, 18 | 19, _)
        | (198, 51, 100)
        | (203, 0, 113) => false,
        _ => true,
    }
}

fn allowed_v6(address: Ipv6Addr) -> bool {
    match address.segments() {
        // Enterprise ULA or ordinary global unicast. Do not tunnel IPv4 through
        // transition, metadata, or IPv4-compatible addresses.
        [0xfc00..=0xfdff, ..] => true,
        [0x2001, 0x0000..=0x01ff | 0x0db8, ..] | [0x2002 | 0x3fff, ..] => false,
        [0x2000..=0x3fff, ..] => true,
        _ => false,
    }
}

async fn addresses(url: &Url, allow_private: bool) -> Result<Vec<SocketAddr>, Error> {
    let port = url.port_or_known_default().ok_or(Error::InvalidUrl)?;
    let mut resolved = match url.host().ok_or(Error::InvalidUrl)? {
        url::Host::Ipv4(address) => vec![(address, port).into()],
        url::Host::Ipv6(address) => vec![(address, port).into()],
        #[cfg(test)]
        url::Host::Domain(name) if fixture::active() => fixture::resolve(name, port),
        url::Host::Domain(name) => timeout(CONNECT, lookup_host((name, port)))
            .await
            .map_err(|_| Error::Dns)?
            .map_err(|_| Error::Dns)?
            .collect(),
    };
    let private = |address: IpAddr| match address {
        IpAddr::V4(address) => address.is_private(),
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or_else(|| address.is_unique_local(), |address| address.is_private()),
    };
    if resolved.is_empty()
        || resolved
            .iter()
            .any(|address| !is_allowed(address.ip()) || (!allow_private && private(address.ip())))
    {
        return Err(Error::DisallowedAddress);
    }
    let mut seen = std::collections::BTreeSet::new();
    resolved.retain(|address| seen.insert(*address));
    Ok(resolved)
}

fn next_redirect(request: &Request<'_>, current: &Url, location: &str) -> Result<Url, Error> {
    let method = request.method.as_str();
    if !request.allow_redirects
        || !matches!(method, "GET" | "HEAD" | "OPTIONS" | "PROPFIND" | "REPORT")
    {
        return Err(Error::Redirect);
    }
    let next = current.join(location).map_err(|_| Error::Redirect)?;
    let next = parse_https(next.as_str()).map_err(|_| Error::Redirect)?;
    if matches!(method, "PROPFIND" | "REPORT") && !same_origin(request.url, &next, request.icloud) {
        return Err(Error::Redirect);
    }
    Ok(next)
}

pub(crate) async fn request(request: Request<'_>) -> Result<Response, Error> {
    request_with_network_policy(request, true).await
}

pub(crate) async fn request_with_network_policy(
    request: Request<'_>,
    allow_private: bool,
) -> Result<Response, Error> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let mut current = parse_https(request.url.as_str())?;
    if request.body.is_some_and(|body| body.len() > MAX_BYTES) {
        return Err(Error::Size);
    }
    for redirects in 0..=MAX_REDIRECTS {
        report(Event::Resolving).await;
        let resolved = addresses(&current, allow_private).await?;
        let mut builder = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(CONNECT)
            .timeout(RESOURCE);
        if let Some(url::Host::Domain(name)) = current.host() {
            builder = builder.resolve_to_addrs(name, &resolved);
        }
        let client = builder.build().map_err(|_| Error::Connect)?;
        let same_provider = same_origin(request.url, &current, request.icloud);
        let mut headers = request.headers.clone();
        // Never allow caller-supplied identity/routing headers to bypass the URL
        // pin. Drop all extra headers when following a cross-origin redirect.
        if !same_provider {
            headers.clear();
        }
        for name in [
            header::HOST,
            header::AUTHORIZATION,
            header::PROXY_AUTHORIZATION,
            header::COOKIE,
            header::CONTENT_LENGTH,
            header::TRANSFER_ENCODING,
            header::CONNECTION,
        ] {
            headers.remove(name);
        }
        headers
            .entry(header::ACCEPT)
            .or_insert(header::HeaderValue::from_static(
                "text/calendar, application/ics;q=0.9, */*;q=0.1",
            ));
        report(Event::Connecting).await;
        let mut outgoing = client
            .request(request.method.clone(), current.clone())
            .header(header::USER_AGENT, "Galaris-Calendar/1")
            .headers(headers);
        if same_provider {
            outgoing = match request.auth {
                Authorization::None => outgoing,
                Authorization::Basic { username, password } if !username.is_empty() => {
                    outgoing.basic_auth(username, password)
                }
                Authorization::Basic { .. } => outgoing,
                Authorization::Bearer(token) => outgoing.bearer_auth(token),
            };
        }
        if let Some(body) = request.body {
            if request.method == Method::PUT {
                report(Event::Transmitting(0, body.len())).await;
                outgoing = outgoing
                    .header(header::CONTENT_LENGTH, body.len())
                    .body(super::monitor::upload(body));
            } else {
                outgoing = outgoing.body(body.to_vec());
            }
        }
        #[cfg(test)]
        let received = fixture::send(outgoing).await;
        #[cfg(not(test))]
        let received = outgoing.send().await;
        let mut incoming = received.map_err(|error| {
            if error.is_connect() {
                Error::Connect
            } else {
                Error::Transfer
            }
        })?;
        let status = incoming.status();
        if request.method == Method::PUT
            && let Some(body) = request.body
        {
            report(Event::Transmitting(body.len(), body.len())).await;
        }
        report(Event::Reached(status.as_u16())).await;
        if [301, 302, 303, 307, 308].contains(&status.as_u16()) {
            if redirects == MAX_REDIRECTS {
                return Err(Error::Redirect);
            }
            let location = incoming
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(Error::Redirect)?;
            current = next_redirect(&request, &current, location)?;
            continue;
        }
        if !status.is_success() && !request.accept_status.contains(&status) {
            return Err(Error::Http(status));
        }
        if incoming
            .content_length()
            .is_some_and(|size| size > MAX_BYTES as u64)
        {
            return Err(Error::Size);
        }
        let headers = incoming.headers().clone();
        let mut content = Vec::new();
        let total = incoming
            .content_length()
            .and_then(|size| usize::try_from(size).ok());
        report(Event::Receiving(0, total)).await;
        while let Some(bytes) = incoming.chunk().await.map_err(|_| Error::Transfer)? {
            if bytes.len() > MAX_BYTES - content.len() {
                return Err(Error::Size);
            }
            content.extend_from_slice(&bytes);
            report(Event::Receiving(content.len(), total)).await;
        }
        if Some(content.len()) != total {
            report(Event::Receiving(content.len(), Some(content.len()))).await;
        }
        return Ok(Response {
            content,
            final_url: current,
            headers,
            status,
        });
    }
    Err(Error::Redirect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_mapped_addresses_obey_the_same_network_rules() {
        for address in [
            "127.0.0.1",
            "::1",
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "100.100.100.200",
            "fe80::1",
            "224.0.0.1",
            "2001:db8::1",
        ] {
            assert!(!is_allowed(address.parse().unwrap()), "{address}");
        }
        for address in [
            "8.8.8.8",
            "10.20.30.40",
            "192.168.3.2",
            "::ffff:192.168.3.2",
            "fd00::1",
            "2606:4700:4700::1111",
        ] {
            assert!(is_allowed(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn only_approved_icloud_shards_share_credentials_and_writes_never_redirect() {
        let first = parse_https("https://caldav.icloud.com/").unwrap();
        let second = parse_https("https://p123-caldav.icloud.com/").unwrap();
        let fake = parse_https("https://p123-caldav.icloud.com.example.invalid/").unwrap();
        assert!(same_origin(&first, &second, true));
        assert!(!same_origin(&first, &second, false));
        assert!(!same_origin(&first, &fake, true));
        assert_eq!(
            parse_https("https://account:secret@example.invalid/").unwrap_err(),
            Error::InvalidUrl
        );

        let mut outgoing = Request {
            method: Method::PUT,
            url: &first,
            auth: Authorization::None,
            headers: HeaderMap::new(),
            body: None,
            accept_status: &[],
            allow_redirects: true,
            icloud: true,
        };
        assert_eq!(
            next_redirect(&outgoing, &first, "/other").unwrap_err(),
            Error::Redirect
        );
        outgoing.method = Method::from_bytes(b"REPORT").unwrap();
        assert_eq!(
            next_redirect(&outgoing, &first, fake.as_str()).unwrap_err(),
            Error::Redirect
        );
        assert_eq!(
            next_redirect(&outgoing, &first, second.as_str()).unwrap(),
            second
        );
    }
}
