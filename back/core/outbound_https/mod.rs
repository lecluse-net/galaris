// One HTTPS request to a validated, DNS-pinned public destination.

use std::net::{IpAddr, SocketAddr};

use reqwest::{
    Client, ClientBuilder, Method, Response,
    header::{self, HeaderMap},
};
use url::{Host, Url};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Refused,
    Unavailable,
}

pub fn validate_url(url: &Url) -> Result<(), Error> {
    if url.scheme() != "https"
        || url.host().is_none()
        || url.port_or_known_default() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Refused);
    }
    Ok(())
}

pub fn public_ip(ip: IpAddr) -> bool {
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

fn client_builder() -> ClientBuilder {
    galaris_core_tls::install_default();
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
}

async fn pinned_client(url: &Url, connect: Option<std::time::Duration>) -> Result<Client, Error> {
    validate_url(url)?;
    let port = url.port_or_known_default().ok_or(Error::Refused)?;
    let mut builder = client_builder();
    if let Some(duration) = connect {
        builder = builder.connect_timeout(duration);
    }
    match url.host().ok_or(Error::Refused)? {
        Host::Domain(name) => {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((name, port))
                    .await
                    .map_err(|_| Error::Unavailable)?
                    .collect();
            if addrs.is_empty()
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

pub async fn send(
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> Result<Response, Error> {
    let client = pinned_client(&url, None).await?;
    request(&client, method, url, headers, body).send().await.map_err(|_| Error::Unavailable)
}

/// Bound DNS resolution as well as the reply, without changing negotiated
/// transfer durations for downloads or the delivery rules for notifications.
pub async fn send_control(
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    default: u32,
) -> Result<Response, Error> {
    let client = galaris_core_settings::remote_control(default, pinned_client(&url, None))
        .await
        .map_err(|_| Error::Unavailable)??;
    let request = request(&client, method, url, headers, body);
    match galaris_core_settings::remote_control_timeout(default) {
        Some(duration) => request.timeout(duration),
        None => request,
    }
        .send()
        .await
        .map_err(|_| Error::Unavailable)
}

/// A delivery with no response after connection is ambiguous. Only failures
/// known to precede transmission can safely go back into the delivery queue.
pub async fn deliver_once(
    url: Url,
    headers: HeaderMap,
    body: Vec<u8>,
    connect: std::time::Duration,
) -> Result<Option<Response>, Error> {
    let client = tokio::time::timeout(connect, pinned_client(&url, Some(connect)))
        .await.map_err(|_| Error::Unavailable)??;
    match request(&client, Method::POST, url, headers, Some(body)).send().await {
        Ok(response) => Ok(Some(response)),
        Err(error) if error.is_connect() => Err(Error::Unavailable),
        Err(_) => Ok(None),
    }
}

fn request(
    client: &Client,
    method: Method,
    url: Url,
    mut headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> reqwest::RequestBuilder {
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
    request
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
