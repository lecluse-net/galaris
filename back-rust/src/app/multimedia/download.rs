//! Credential-free, DNS-pinned HTTPS downloads of signed provider artifacts.
use std::time::Duration;

use reqwest::{Method, header::HeaderMap};
use url::Url;

use super::{
    contracts::{ExchangeError, MAX_OUTPUT_BYTES},
    provider::bounded,
};
use crate::core::outbound_https;

pub(super) fn validate(url: &Url) -> Result<(), ExchangeError> {
    if url.port_or_known_default() != Some(443) {
        return Err(ExchangeError::InvalidOutput);
    }
    outbound_https::validate_url(url).map_err(|_| ExchangeError::InvalidOutput)
}

pub(super) async fn fetch(url: Url) -> Result<Vec<u8>, ExchangeError> {
    validate(&url)?;
    let response = outbound_https::send(
        Method::GET,
        url,
        HeaderMap::new(),
        None,
        Duration::from_secs(8),
        Duration::from_secs(60),
    )
    .await
    .map_err(|error| match error {
        outbound_https::Error::Refused => ExchangeError::InvalidOutput,
        outbound_https::Error::Unavailable => ExchangeError::Unavailable,
    })?;
    if !response.status().is_success() {
        return Err(
            if matches!(
                response.status().as_u16(),
                401 | 403 | 404 | 408 | 410 | 429
            ) || response.status().is_server_error()
            {
                ExchangeError::Unavailable
            } else {
                ExchangeError::InvalidOutput
            },
        );
    }
    bounded(response, MAX_OUTPUT_BYTES).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    #[test]
    fn rejects_private_special_and_redirectable_destinations() {
        for ip in [
            "127.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.0.0.1",
            "::1",
            "::ffff:8.8.8.8",
            "2002:7f00:1::",
            "2001:db8::1",
        ] {
            assert!(!outbound_https::public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(outbound_https::public_ip(IpAddr::V4(Ipv4Addr::new(
            8, 8, 8, 8
        ))));
        assert!(
            validate(&Url::parse("https://media.example.invalid/result?sig=example").unwrap())
                .is_ok()
        );
        for url in [
            "http://media.example.invalid/x",
            "https://user@media.example.invalid/x",
            "https://media.example.invalid:444/x",
            "https://media.example.invalid/x#token",
        ] {
            assert!(validate(&Url::parse(url).unwrap()).is_err());
        }
    }
}
