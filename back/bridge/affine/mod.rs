//! AFFiNE uses a credential-scoped session and returns opaque blob keys.
//! Never forward the account to a different origin or replay an upload.
mod session;
use reqwest::{
    Client, StatusCode,
    header::{self, HeaderMap, HeaderValue},
    redirect::Policy,
};
use session::{Cookies, Grant, Session, session};
use std::{collections::HashSet, sync::Arc, time::Instant};
use url::Url;

use crate::core::params::crypto::Encryption;

pub(crate) struct Blobs {
    client: Client,
    base: Url,
    root: Url,
    login: Url,
    email: String,
    password: String,
    session: Session,
    encryption: Encryption,
}

fn workspace(value: &str) -> bool {
    !matches!(value, "" | "blob" | "blobs" | "." | "..")
        && !value.contains(['/', '\\'])
        && !value.chars().any(char::is_control)
}

fn single(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && !value.contains(['/', '\\'])
        && !value.chars().any(char::is_control)
}

impl Blobs {
    pub(crate) fn new(
        base: &str,
        email: String,
        password: String,
        identity: [u8; 32],
        encryption: &Encryption,
    ) -> Option<Self> {
        let mut base = Url::parse(base).ok()?;
        if !matches!(base.scheme(), "http" | "https")
            || !base.username().is_empty()
            || base.password().is_some()
            || email.is_empty()
            || password.is_empty()
        {
            return None;
        }
        base.set_fragment(None);
        let mut root = base.clone();
        root.path_segments_mut().ok()?.pop_if_empty().push("api");
        let mut login = root.clone();
        login.path_segments_mut().ok()?.extend(["auth", "sign-in"]);
        root.path_segments_mut().ok()?.push("workspaces");
        let client = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .ok()?;
        Some(Self {
            client,
            base,
            root,
            login,
            email,
            password,
            session: session(identity)?,
            encryption: encryption.clone(),
        })
    }

    fn accepts(&self, url: &Url) -> bool {
        url.origin() == self.base.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url
                .path()
                .strip_prefix(self.base.path().trim_end_matches('/'))
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
    }

    fn redirected(&self, response: &reqwest::Response) -> Option<Url> {
        let location = response.headers().get(header::LOCATION)?.to_str().ok()?;
        let mut next = response.url().join(location).ok()?;
        next.set_fragment(None);
        self.accepts(&next).then_some(next)
    }

    async fn authenticate(&self, target: &Url) -> Option<(Cookies, Arc<str>)> {
        let mut state = self.session.lock().await;
        if let Some(grant) = state.as_ref().filter(|g| g.until > Instant::now()) {
            grant.sealed.as_ref()?;
            if let Some(request) = grant.request(&self.encryption, target) {
                return Some(request);
            }
        }
        *state = None;
        let body = serde_json::to_vec(&serde_json::json!({
            "email": self.email, "password": self.password
        }))
        .ok()?;
        let mut cookies = Cookies::default();
        let mut url = self.login.clone();
        let mut post = true;
        let mut visited = HashSet::new();
        loop {
            if !visited.insert((post, url.clone())) {
                return None;
            }
            let mut request = if post {
                self.client
                    .post(url.clone())
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.clone())
            } else {
                self.client.get(url.clone())
            };
            if let Some(cookie) = cookies.header(&url) {
                request = request.header(header::COOKIE, cookie);
            }
            let response = request.send().await.ok()?;
            cookies.update(response.headers(), &url);
            match response.status() {
                StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT => break,
                StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER => {
                    post = false;
                    url = self.redirected(&response)?;
                }
                StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT => {
                    url = self.redirected(&response)?;
                }
                status => {
                    *state = Grant::limited(status, response.headers());
                    return None;
                }
            }
        }
        let grant = Grant::issued(&cookies, &self.encryption)?;
        let request = grant.request(&self.encryption, target)?;
        *state = Some(grant);
        Some(request)
    }

    async fn rejected(&self, issued: &Arc<str>) {
        let mut session = self.session.lock().await;
        if session
            .as_ref()
            .and_then(|g| g.sealed.as_ref())
            .is_some_and(|active| Arc::ptr_eq(active, issued))
        {
            *session = None;
        }
    }

    fn blob_url(&self, encoded: &str) -> Option<Url> {
        let path = crate::app::file_share::locator::decode(encoded)?;
        if path.starts_with("https://") || path.starts_with("http://") {
            let mut url = Url::parse(if encoded.contains("://") {
                encoded
            } else {
                &path
            })
            .ok()?;
            if !self.accepts(&url) {
                return None;
            }
            let suffix = url
                .path()
                .strip_prefix(self.root.path())?
                .strip_prefix('/')?;
            let decoded = crate::app::file_share::locator::decode(suffix)?;
            let (space, key) = decoded.split_once("/blobs/")?;
            if !workspace(space) || !single(key) {
                return None;
            }
            url.set_fragment(None);
            return Some(url);
        }
        let (space, remote) = path.trim_matches('/').split_once('/')?;
        let key = remote
            .strip_prefix("blob/")
            .or_else(|| remote.strip_prefix("blobs/"))
            .unwrap_or(remote);
        if !workspace(space) || !single(key) {
            return None;
        }
        let mut url = self.root.clone();
        url.path_segments_mut().ok()?.extend([space, "blobs", key]);
        Some(url)
    }

    fn coordinates(&self, encoded: &str) -> Option<(String, String)> {
        // Resolve absolute references with the very same account and path
        // checks as a read. Never treat a URL's scheme as a workspace name.
        let url = self.blob_url(encoded)?;
        let mut parts = url.path_segments()?.rev();
        let key = crate::app::file_share::locator::decode(parts.next()?)?;
        let space = crate::app::file_share::locator::decode(parts.nth(1)?)?;
        Some((space, key))
    }

    pub(crate) fn name(&self, encoded: &str) -> Option<String> {
        self.coordinates(encoded).map(|(_, key)| key)
    }

    pub(crate) async fn readable(&self, encoded: &str) -> Option<()> {
        self.open(encoded).await.map(|_| ())
    }

    pub(crate) async fn open(&self, encoded: &str) -> Option<reqwest::Response> {
        self.open_range(encoded, None).await
    }

    pub(crate) async fn open_range(
        &self,
        encoded: &str,
        span: Option<(u64, u64)>,
    ) -> Option<reqwest::Response> {
        let mut url = self.blob_url(encoded)?;
        let mut visited = HashSet::new();
        let (mut cookies, issued) = self.authenticate(&url).await?;
        let response = loop {
            if !visited.insert(url.clone()) {
                return None;
            }
            let mut request = self
                .client
                .get(url.clone())
                .header(header::ACCEPT_ENCODING, "identity");
            if let Some(cookie) = cookies.header(&url) {
                request = request.header(header::COOKIE, cookie);
            }
            if let Some((first, length)) = span {
                let last = first.checked_add(length.checked_sub(1)?)?;
                request = request.header(header::RANGE, format!("bytes={first}-{last}"));
            }
            let response = request.send().await.ok()?;
            match response.status() {
                StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT => {
                    cookies.update(response.headers(), &url);
                    url = self.redirected(&response)?;
                }
                StatusCode::UNAUTHORIZED => {
                    self.rejected(&issued).await;
                    return None;
                }
                _ => break response,
            }
        };
        if response.status() != StatusCode::OK
            && !(span.is_some() && response.status() == StatusCode::PARTIAL_CONTENT)
        {
            return None;
        }
        let headers = response.headers();
        let kind = headers
            .get(header::CONTENT_TYPE)
            .map_or(Some(""), |v| v.to_str().ok())?
            .split(';')
            .next()?
            .trim()
            .to_ascii_lowercase();
        let attachment = headers
            .get(header::CONTENT_DISPOSITION)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().starts_with("attachment"));
        (attachment || !matches!(kind.as_str(), "text/html" | "application/xhtml+xml"))
            .then_some(response)
    }

    pub(crate) fn collection(encoded: &str) -> Option<String> {
        let path = crate::app::file_share::locator::decode(encoded)?;
        let space = path.strip_suffix('/').unwrap_or(&path);
        workspace(space).then(|| space.to_owned())
    }

    /// The workspace receives a new content-addressed blob. The server,
    /// not the submitted filename, selects the canonical key.
    pub(crate) async fn upload(
        &self,
        encoded: &str,
        content: Vec<u8>,
    ) -> Result<String, StatusCode> {
        use reqwest::multipart::{Form, Part};
        use serde_json::{Value, json};
        const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
        const UNKNOWN: StatusCode = StatusCode::BAD_GATEWAY;

        let (space, name) = self.coordinates(encoded).ok_or(INVALID)?;
        let mut endpoint = self.base.clone();
        endpoint
            .path_segments_mut()
            .map_err(|_| INVALID)?
            .pop_if_empty()
            .push("graphql");
        let (cookies, issued) = self
            .authenticate(&endpoint)
            .await
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let cookie = cookies.header(&endpoint).ok_or(StatusCode::UNAUTHORIZED)?;
        let literal = serde_json::to_string(&space).map_err(|_| INVALID)?;
        let query = format!(
            "mutation setBlob($blob: Upload!) {{ setBlob(workspaceId: {literal}, blob: $blob) }}"
        );
        let form = Form::new()
            .text(
                "operations",
                json!({"query":query,"variables":{"blob":null}}).to_string(),
            )
            .text("map", json!({"0":["variables.blob"]}).to_string())
            .part(
                "0",
                Part::bytes(content)
                    .file_name(name)
                    .mime_str("application/octet-stream")
                    .map_err(|_| INVALID)?,
            );
        let response = self
            .client
            .post(endpoint)
            .header(header::COOKIE, cookie)
            .multipart(form)
            .send()
            .await
            .map_err(|_| UNKNOWN)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            self.rejected(&issued).await;
        }
        if response.status().is_client_error() {
            return Err(response.status());
        }
        if !response.status().is_success() {
            return Err(UNKNOWN);
        }
        let body = response.bytes().await.map_err(|_| UNKNOWN)?;
        let result: Value = serde_json::from_slice(&body).map_err(|_| UNKNOWN)?;
        let key = result["data"]["setBlob"]
            .as_str()
            .filter(|value| single(value))
            .ok_or(UNKNOWN)?;
        Ok(format!("{space}/{key}"))
    }
}

#[cfg(test)]
include!("tests/cases.rs");
