//! Credential-free, DNS-pinned HTTPS downloads of signed provider artifacts.
use reqwest::{Method, header::HeaderMap};
use url::Url;

use super::{contracts::ExchangeError, transport::read_body};
use galaris_core_outbound_https as outbound_https;

pub(super) fn validate(url: &Url) -> Result<(), ExchangeError> {
    outbound_https::validate_url(url).map_err(|_| ExchangeError::InvalidOutput)
}

pub async fn fetch(url: Url) -> Result<Vec<u8>, ExchangeError> {
    validate(&url)?;
    let response = outbound_https::send(
        Method::GET,
        url,
        HeaderMap::new(),
        None,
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
    read_body(response).await
}

#[cfg(test)]
#[path = "tests/download/mod.rs"]
mod tests;
