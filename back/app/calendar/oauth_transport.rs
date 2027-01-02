//! Calendar owns the bridge's network policy for OAuth requests.
use crate::{
    app::calendar::provider::transport::{self, Authorization, Request},
    core::http::ApiError,
};
use reqwest::{Method, StatusCode, header::{self, HeaderMap}};
use url::Url;

pub(crate) fn endpoint(value: &str) -> Option<Url> {
    transport::parse_https(value).ok()
}

pub(crate) async fn exchange(
    url: &Url,
    resource: &Url,
    form: &str,
) -> Result<(StatusCode, Vec<u8>), ApiError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let response = transport::request_with_network_policy(
        Request {
            method: Method::POST,
            url,
            auth: Authorization::None,
            headers,
            body: Some(form.as_bytes()),
            accept_status: &[StatusCode::BAD_REQUEST, StatusCode::UNAUTHORIZED],
            allow_redirects: false,
            icloud: false,
        },
        url.origin() == resource.origin(),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Calendar OAuth provider unavailable",
        )
    })?;
    Ok((response.status, response.content))
}
