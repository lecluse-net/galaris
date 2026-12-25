use std::{collections::HashSet, fmt, time::Duration};

use reqwest::{Client, Method, Url, header::*, redirect::Policy, retry};
use serde_json::{Map, Value};
#[cfg(test)]
use serde_json::json;

type Object = Map<String, Value>;

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CATALOGUE_BYTES: usize = 32 * 1024 * 1024;
const MAX_PAGES: usize = 128;
const MAX_ROWS: usize = 50_000;
const API_KEY: HeaderName = HeaderName::from_static("x-n8n-api-key");

/// No URL, headers or response body in diagnostics or retry classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Error {
    pub(crate) code: &'static str,
    pub(crate) retryable: bool,
    /// Once the webhook was attempted, a failed response does not prove
    /// that the workflow did not run.
    pub(crate) webhook_attempted: bool,
}

impl Error {
    pub(super) const fn new(code: &'static str, retryable: bool) -> Self {
        Self {
            code,
            retryable,
            webhook_attempted: false,
        }
    }

    pub(super) fn after_webhook(self) -> Self {
        Self {
            webhook_attempted: true,
            ..self
        }
    }

    fn transport(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::new("engine_timeout", true)
        } else {
            Self::new("engine_unreachable", true)
        }
    }

    fn status(status: u16) -> Self {
        match status {
            300..=399 => Self::new("unexpected_redirect", false),
            400 | 409 | 422 => Self::new("invalid_request", false),
            401 | 403 => Self::new("unauthorized", false),
            404 => Self::new("not_found", false),
            429 => Self::new("rate_limited", true),
            502..=504 => Self::new("engine_unreachable", true),
            other => Self::new("n8n_http_error", other >= 500),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code)
    }
}

impl std::error::Error for Error {}

/// Only installation configuration may choose an origin. Provider-returned
/// IDs and webhook paths are appended as encoded path segments, never joined
/// as URLs. Self-hosted installations can intentionally use an internal n8n.
pub(super) fn base_url(value: &str, code: &'static str) -> Result<Url, Error> {
    let url = Url::parse(value.trim()).map_err(|_| Error::new(code, false))?;
    if matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        Ok(url)
    } else {
        Err(Error::new(code, false))
    }
}

pub(super) fn append_path(base: &Url, parts: &[&str], code: &'static str) -> Result<Url, Error> {
    if parts.iter().any(|part| {
        part.is_empty() || matches!(*part, "." | "..") || part.chars().any(char::is_control)
    }) {
        return Err(Error::new(code, false));
    }
    let mut result = base.clone();
    result
        .path_segments_mut()
        .map_err(|_| Error::new(code, false))?
        .pop_if_empty()
        .extend(parts);
    Ok(result)
}

pub(super) fn secret_header(value: &str, code: &'static str) -> Result<HeaderValue, Error> {
    let mut header = HeaderValue::from_str(value).map_err(|_| Error::new(code, false))?;
    header.set_sensitive(true);
    Ok(header)
}

pub(super) struct N8nClient {
    api_base: Url,
    api_key: HeaderValue,
    http: Client,
    timeout: Duration,
}

impl N8nClient {
    pub(super) fn new(base: &Url, api_key: &str, timeout: Duration) -> Result<Self, Error> {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            crate::core::tls::install_default();
        }
        let http = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(retry::never())
            .timeout(timeout)
            .build()
            .map_err(|_| Error::new("engine_unreachable", true))?;
        Ok(Self {
            api_base: append_path(base, &["api", "v1"], "invalid_api_url")?,
            api_key: secret_header(api_key, "invalid_api_key")?,
            http,
            timeout,
        })
    }

    async fn request(
        &self,
        method: Method,
        target: Url,
        headers: HeaderMap,
        body: Option<&Object>,
        max_bytes: usize,
    ) -> Result<(Object, usize), Error> {
        let mut request = self.http.request(method, target).headers(headers);
        if let Some(body) = body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(serde_json::to_vec(body).map_err(|_| Error::new("invalid_request", false))?);
        }
        let mut response = request.send().await.map_err(Error::transport)?;
        if !response.status().is_success() {
            return Err(Error::status(response.status().as_u16()));
        }
        let too_large = Error::new("response_too_large", false);
        if response
            .content_length()
            .is_some_and(|len| len > max_bytes as u64)
        {
            return Err(too_large);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(Error::transport)? {
            if chunk.len() > max_bytes - bytes.len() {
                return Err(too_large);
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Ok((Object::new(), 0));
        }
        match serde_json::from_slice(&bytes).map_err(|_| Error::new("invalid_response", false))? {
            Value::Object(object) => Ok((object, bytes.len())),
            value => Ok((Object::from_iter([("data".into(), value)]), bytes.len())),
        }
    }

    async fn api_request(
        &self,
        method: Method,
        parts: &[&str],
        query: &[(&str, &str)],
        body: Option<&Object>,
        max_bytes: usize,
    ) -> Result<(Object, usize), Error> {
        if self.api_key.is_empty() {
            return Err(Error::new("missing_api_key", false));
        }
        let mut target = append_path(&self.api_base, parts, "invalid_request")?;
        if !query.is_empty() {
            target.query_pairs_mut().extend_pairs(query);
        }
        let mut headers = HeaderMap::new();
        headers.insert(API_KEY, self.api_key.clone());
        self.request(method, target, headers, body, max_bytes).await
    }

    async fn api(
        &self,
        method: Method,
        parts: &[&str],
        query: &[(&str, &str)],
        body: Option<&Object>,
    ) -> Result<Object, Error> {
        self.api_request(method, parts, query, body, MAX_RESPONSE_BYTES)
            .await
            .map(|page| page.0)
    }

    #[cfg(test)]
    async fn list_all(&self, resource: &str, query: &[(&str, &str)]) -> Result<Vec<Object>, Error> {
        let mut rows = Vec::new();
        self.visit(resource, query, |row| {
            rows.push(row);
            Ok(())
        })
        .await?;
        Ok(rows)
    }

    async fn visit(
        &self,
        resource: &str,
        query: &[(&str, &str)],
        emit: impl FnMut(Object) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        tokio::time::timeout(self.timeout, self.pages(resource, query, emit))
            .await
            .map_err(|_| Error::new("engine_timeout", true))?
    }

    async fn pages(
        &self,
        resource: &str,
        query: &[(&str, &str)],
        mut emit: impl FnMut(Object) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let mut seen = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut rows = 0;
        let mut bytes_remaining = MAX_CATALOGUE_BYTES;
        for _ in 0..MAX_PAGES {
            let mut query = query.to_vec();
            if let Some(cursor) = &cursor {
                query.push(("cursor", cursor));
            }
            let limit = MAX_RESPONSE_BYTES.min(bytes_remaining);
            let (mut payload, bytes) = self
                .api_request(Method::GET, &[resource], &query, None, limit)
                .await
                .map_err(|error| {
                    if limit < MAX_RESPONSE_BYTES && error.code == "response_too_large" {
                        Error::new("catalogue_too_large", false)
                    } else {
                        error
                    }
                })?;
            bytes_remaining -= bytes;
            let Some(Value::Array(page)) = payload.remove("data") else {
                return Err(Error::new("invalid_response", false));
            };
            for entry in page {
                if let Value::Object(row) = entry {
                    if rows == MAX_ROWS {
                        return Err(Error::new("catalogue_too_large", false));
                    }
                    emit(row)?;
                    rows += 1;
                }
            }
            cursor = match payload.remove("nextCursor") {
                None | Some(Value::Null) => return Ok(rows),
                Some(Value::String(cursor)) if cursor.is_empty() => return Ok(rows),
                Some(Value::String(cursor)) if seen.insert(cursor.clone()) => Some(cursor),
                _ => return Err(Error::new("invalid_response", false)),
            }
        }
        Err(Error::new("catalogue_too_large", false))
    }

    // The setup probe only counts workflows. Discovery projects each row
    // immediately, so raw provider payloads never accumulate across pages.
    pub(super) async fn visit_workflows(
        &self,
        active: Option<bool>,
        emit: impl FnMut(Object) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let query = active.map(|active| ("active", if active { "true" } else { "false" }));
        self.visit("workflows", query.as_slice(), emit).await
    }

    pub(super) async fn get_workflow(&self, id: &str) -> Result<Object, Error> {
        self.api(Method::GET, &["workflows", id], &[], None).await
    }

    #[cfg(test)]
    pub(super) async fn update_workflow(&self, id: &str, body: &Object) -> Result<Object, Error> {
        self.api(Method::PUT, &["workflows", id], &[], Some(body))
            .await
    }

    #[cfg(test)]
    pub(super) async fn create_credential(
        &self,
        name: &str,
        kind: &str,
        data: &Object,
    ) -> Result<Object, Error> {
        let body = Object::from_iter([
            ("name".into(), json!(name)),
            ("type".into(), json!(kind)),
            ("data".into(), json!(data)),
        ]);
        self.api(Method::POST, &["credentials"], &[], Some(&body))
            .await
    }

    #[cfg(test)]
    pub(super) async fn list_credentials(&self) -> Result<Vec<Object>, Error> {
        self.list_all("credentials", &[]).await
    }

    #[cfg(test)]
    pub(super) async fn list_executions(
        &self,
        workflow_id: Option<&str>,
        limit: u16,
    ) -> Result<Vec<Object>, Error> {
        let limit = limit.clamp(1, 250).to_string();
        let mut query = vec![("limit", limit.as_str())];
        if let Some(id) = workflow_id {
            query.push(("workflowId", id));
        }
        self.list_all("executions", &query).await
    }

    pub(super) async fn get_execution(
        &self,
        id: &str,
        include_data: bool,
    ) -> Result<Object, Error> {
        self.api(
            Method::GET,
            &["executions", id],
            &[("includeData", if include_data { "true" } else { "false" })],
            None,
        )
        .await
    }

    pub(super) async fn stop_execution(&self, id: &str) -> Result<Object, Error> {
        self.api(Method::POST, &["executions", id, "stop"], &[], None)
            .await
            .map_err(|error| match error.code {
                "not_found" | "invalid_request" => Error::new("cancel_unsupported", false),
                _ => error,
            })
    }

    pub(super) async fn call_webhook(
        &self,
        url: Url,
        payload: &Object,
        headers: HeaderMap,
    ) -> Result<Object, Error> {
        self.request(
            Method::POST,
            url,
            headers,
            Some(payload),
            MAX_RESPONSE_BYTES,
        )
        .await
        .map(|page| page.0)
    }
}
