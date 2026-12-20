//! AFFiNE blob reads. A session is scoped to the exact
//! configured account. Neither redirects nor absolute blob URLs are followed.
use reqwest::{
    Client, StatusCode,
    header::{self, HeaderMap, HeaderValue},
    redirect::Policy,
};
use std::{
    collections::VecDeque,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

use crate::core::params::crypto::Encryption;

type Session = Arc<AsyncMutex<Option<Grant>>>;
const TTL: u64 = 600;
const MAX_SESSIONS: usize = 128;
const MAX_SEALED_BYTES: usize = 16 * 1024;
static SESSIONS: LazyLock<Mutex<VecDeque<([u8; 32], Session)>>> = LazyLock::new(Default::default);

struct Grant {
    until: Instant,
    sealed: Option<Arc<str>>,
}

impl Grant {
    fn request(&self, encryption: &Encryption) -> Option<(HeaderValue, Arc<str>)> {
        let sealed = self.sealed.as_ref()?;
        let value = encryption.decrypt(sealed).ok()?;
        let mut cookie = HeaderValue::from_str(&value).ok()?;
        cookie.set_sensitive(true);
        Some((cookie, sealed.clone()))
    }

    fn retainable(&self) -> bool {
        self.sealed.as_ref().is_none_or(|value| value.len() <= MAX_SEALED_BYTES)
    }
}

fn session(identity: [u8; 32]) -> Option<Session> {
    let mut sessions = SESSIONS.lock().ok()?;
    let slot = if let Some(index) = sessions.iter().position(|(id, _)| *id == identity) {
        sessions.remove(index)?.1
    } else {
        let now = Instant::now();
        sessions.retain(|(_, slot)| {
            Arc::strong_count(slot) > 1 || match slot.try_lock() {
                Ok(state) => state.as_ref().is_some_and(|grant| grant.until > now),
                Err(_) => true,
            }
        });
        if sessions.len() >= MAX_SESSIONS {
            let pos = sessions
                .iter()
                .position(|(_, value)| Arc::strong_count(value) == 1)?;
            sessions.remove(pos);
        }
        Session::default()
    };
    sessions.push_back((identity, slot.clone()));
    Some(slot)
}

// Accept only cookies scoped to the fixed API origin and the whole blob path.
// A session retains only a sealed cookie or a bounded rate-limit deadline.
fn cookie(headers: &HeaderMap, root: &Url, encryption: &Encryption) -> Option<Grant> {
    let mut pairs = Vec::new();
    let mut ttl = TTL;
    for raw in headers.get_all(header::SET_COOKIE) {
        let mut parts = raw.to_str().ok()?.split(';').map(str::trim);
        let pair = parts.next()?;
        let (name, value) = pair.split_once('=')?;
        if name.is_empty()
            || value.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            continue;
        }
        let mut path_allowed = false;
        let mut permitted = true;
        let mut max_age = TTL;
        for attribute in parts {
            let (field, value) = attribute.split_once('=').unwrap_or((attribute, ""));
            match field.trim().to_ascii_lowercase().as_str() {
                "secure" if root.scheme() != "https" => permitted = false,
                "domain"
                    if !root
                        .host_str()?
                        .eq_ignore_ascii_case(value.trim_start_matches('.')) =>
                {
                    permitted = false
                }
                "path" => {
                    path_allowed = value.starts_with('/')
                        && root
                            .path()
                            .starts_with(&format!("{}/", value.trim_end_matches('/')))
                }
                "max-age" => max_age = max_age.min(value.parse().unwrap_or(0)),
                "expires" => {
                    if let Ok(date) = chrono::DateTime::parse_from_rfc2822(value) {
                        max_age = max_age
                            .min((date.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64);
                    } else {
                        permitted = false;
                    }
                }
                _ => {}
            }
        }
        if permitted && path_allowed && max_age > 0 {
            pairs.push(pair);
            ttl = ttl.min(max_age);
        }
    }
    if pairs.is_empty() {
        return None;
    }
    Some(Grant {
        until: Instant::now() + Duration::from_secs(ttl),
        sealed: Some(encryption.encrypt(&pairs.join("; ")).into()),
    })
}

pub(crate) struct Blobs {
    client: Client,
    root: Url,
    login: Url,
    email: String,
    password: String,
    session: Session,
    encryption: Encryption,
}

impl Blobs {
    pub(crate) fn new(
        base: &str,
        email: String,
        password: String,
        identity: [u8; 32],
        encryption: &Encryption,
    ) -> Option<Self> {
        let mut root = Url::parse(base).ok()?;
        if !matches!(root.scheme(), "http" | "https")
            || !root.username().is_empty()
            || root.password().is_some()
            || root.query().is_some()
            || root.fragment().is_some()
            || email.is_empty()
            || password.is_empty()
        {
            return None;
        }
        root.path_segments_mut().ok()?.pop_if_empty().push("api");
        let mut login = root.clone();
        login.path_segments_mut().ok()?.extend(["auth", "sign-in"]);
        root.path_segments_mut().ok()?.push("workspaces");
        let client = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .ok()?;
        Some(Self {
            client,
            root,
            login,
            email,
            password,
            session: session(identity)?,
            encryption: encryption.clone(),
        })
    }

    async fn authenticate(&self) -> Option<(HeaderValue, Arc<str>)> {
        let mut state = self.session.lock().await;
        if let Some(grant) = state.as_ref().filter(|g| g.until > Instant::now()) {
            return grant.request(&self.encryption);
        }
        *state = None;
        let body =
            serde_json::to_vec(&serde_json::json!({"email":self.email,"password":self.password}))
                .ok()?;
        let response = self
            .client
            .post(self.login.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .ok()?;
        let grant = match response.status() {
            StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT => {
                cookie(response.headers(), &self.root, &self.encryption)
            }
            StatusCode::TOO_MANY_REQUESTS => {
                let delay = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                    .unwrap_or(60)
                    .clamp(1, TTL);
                Some(Grant {
                    until: Instant::now() + Duration::from_secs(delay),
                    sealed: None,
                })
            }
            _ => None,
        }?;
        let request = grant.request(&self.encryption);
        if grant.retainable() {
            *state = Some(grant);
        }
        request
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
        if encoded.len() > 4096 || encoded.contains(['?', '#']) {
            return None;
        }
        let path = super::file_locator::decode(encoded)?;
        let (workspace, remote) = path.trim().trim_matches('/').split_once('/')?;
        let key = remote
            .strip_prefix("blob/")
            .or_else(|| remote.strip_prefix("blobs/"))
            .unwrap_or(remote);
        if matches!(workspace, "" | "blob" | "blobs" | "." | "..")
            || key.is_empty()
            || key.contains('/')
            || matches!(key, "." | "..")
        {
            return None;
        }
        let mut url = self.root.clone();
        url.path_segments_mut()
            .ok()?
            .extend([workspace, "blobs", key]);
        let (cookie, issued) = self.authenticate().await?;
        let mut request = self
            .client
            .get(url)
            .header(header::COOKIE, cookie)
            .header(header::ACCEPT_ENCODING, "identity");
        if let Some((first, length)) = span {
            let last = first.checked_add(length.checked_sub(1)?)?;
            request = request.header(header::RANGE, format!("bytes={first}-{last}"));
        }
        let response = request.send().await.ok()?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let mut session = self.session.lock().await;
            if session
                .as_ref()
                .and_then(|g| g.sealed.as_ref())
                .is_some_and(|active| Arc::ptr_eq(active, &issued))
            {
                *session = None;
            }
        }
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
}

#[test]
fn blob_session_respects_cookie_scope_expiry_and_retained_size() {
    let encryption = Encryption::from_master_key(
        Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="), false,
    )
    .unwrap();
    let root = Url::parse("https://files.example.invalid/api/workspaces").unwrap();
    let mut headers = HeaderMap::new();
    for rejected in [
        "expired=value; Path=/; Max-Age=0",
        "foreign=value; Domain=other.example.invalid; Path=/",
        "narrow=value; Path=/api/auth",
    ] {
        headers.append(header::SET_COOKIE, HeaderValue::from_static(rejected));
    }
    assert!(cookie(&headers, &root, &encryption).is_none());
    headers.append(header::SET_COOKIE, HeaderValue::from_static("session=fixture; Path=/api; Secure"));
    let grant = cookie(&headers, &root, &encryption).unwrap();
    let (header, issued) = grant.request(&encryption).unwrap();
    assert_eq!(header, "session=fixture");
    assert!(header.is_sensitive());
    assert!(grant.retainable());
    let replacement = cookie(&headers, &root, &encryption).unwrap();
    // A late unauthorized response belongs only to its own session generation.
    assert!(Arc::ptr_eq(&issued, &grant.request(&encryption).unwrap().1));
    assert!(!Arc::ptr_eq(&issued, &replacement.request(&encryption).unwrap().1));
    headers.append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!("extra={}; Path=/", "x".repeat(MAX_SEALED_BYTES))).unwrap(),
    );
    let oversized = cookie(&headers, &root, &encryption).unwrap();
    assert!(oversized.request(&encryption).is_some());
    assert!(!oversized.retainable());
}
