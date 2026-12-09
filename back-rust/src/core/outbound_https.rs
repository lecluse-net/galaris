//! One HTTPS request to a validated, DNS-pinned public destination.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use reqwest::{
    Client, ClientBuilder, Method, Response,
    header::{self, HeaderMap},
};
use url::{Host, Url};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Refused,
    Unavailable,
}

pub(crate) fn validate_url(url: &Url) -> Result<(), Error> {
    if url.scheme() != "https"
        || url.host().is_none()
        || url.port_or_known_default() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 8192
    {
        return Err(Error::Refused);
    }
    Ok(())
}

pub(crate) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_documentation()
                || ip.is_broadcast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && matches!(b, 18 | 19))
                || (a == 192 && b == 88 && c == 99))
        }
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            first & 0xe000 == 0x2000
                && first != 0x2002
                && !(first == 0x2001 && (second <= 0x01ff || second == 0x0db8))
                && first != 0x3fff
        }
    }
}

fn client_builder(connect: Duration, overall: Duration) -> ClientBuilder {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(overall)
        .connect_timeout(connect)
}

async fn pinned_client(url: &Url, connect: Duration, overall: Duration) -> Result<Client, Error> {
    validate_url(url)?;
    let port = url.port_or_known_default().ok_or(Error::Refused)?;
    let mut builder = client_builder(connect, overall);
    match url.host().ok_or(Error::Refused)? {
        Host::Domain(name) => {
            let addrs: Vec<SocketAddr> =
                tokio::time::timeout(connect, tokio::net::lookup_host((name, port)))
                    .await
                    .map_err(|_| Error::Unavailable)?
                    .map_err(|_| Error::Unavailable)?
                    .take(33)
                    .collect();
            if addrs.is_empty()
                || addrs.len() > 32
                || addrs.iter().any(|addr| !public_ip(addr.ip()))
            {
                return Err(Error::Refused);
            }
            builder = builder.resolve_to_addrs(name, &addrs);
        }
        Host::Ipv4(ip) if !public_ip(IpAddr::V4(ip)) => return Err(Error::Refused),
        Host::Ipv6(ip) if !public_ip(IpAddr::V6(ip)) => return Err(Error::Refused),
        _ => (),
    }
    builder.build().map_err(|_| Error::Unavailable)
}

pub(crate) async fn send(
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    connect: Duration,
    overall: Duration,
) -> Result<Response, Error> {
    let client = pinned_client(&url, connect, overall).await?;
    request(&client, method, url, headers, body).await
}

async fn request(
    client: &Client,
    method: Method,
    url: Url,
    mut headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> Result<Response, Error> {
    // The pinned URL owns routing. Preserve destination credentials (VAPID),
    // but never send proxy credentials or caller-selected routing/framing.
    for name in [
        header::HOST,
        header::PROXY_AUTHORIZATION,
        header::CONNECTION,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
    ] {
        headers.remove(name);
    }
    let mut request = client.request(method, url).headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }
    request.send().await.map_err(|_| Error::Unavailable)
}

#[cfg(test)]
mod tests;
