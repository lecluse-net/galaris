//! Session admission is account-local. Cache pressure can evict an idle
//! entry but cannot refuse a concurrent login or interrupt an active reader.
use super::{Encryption, HeaderMap, HeaderValue, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Mutex as AsyncMutex;

pub(super) type Session = Arc<AsyncMutex<Option<Grant>>>;
const TTL: Duration = Duration::from_secs(600);
const MAX_IDLE: usize = 128;
static SESSIONS: LazyLock<Mutex<VecDeque<([u8; 32], Session)>>> = LazyLock::new(Default::default);

pub(super) struct Grant {
    pub(super) until: Instant,
    pub(super) sealed: Option<Arc<str>>,
}

impl Grant {
    pub(super) fn issued(cookies: &Cookies, encryption: &Encryption) -> Option<Self> {
        let value = serde_json::to_string(cookies).ok()?;
        Some(Self {
            until: Instant::now() + TTL,
            sealed: Some(encryption.encrypt(&value).into()),
        })
    }

    pub(super) fn limited(status: StatusCode, headers: &HeaderMap) -> Option<Self> {
        if status != StatusCode::TOO_MANY_REQUESTS {
            return None;
        }
        let raw = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
        let seconds = raw.parse::<u64>().ok().or_else(|| {
            let at = chrono::DateTime::parse_from_rfc2822(raw).ok()?;
            u64::try_from(at.timestamp() - chrono::Utc::now().timestamp()).ok()
        })?;
        Some(Self {
            until: Instant::now().checked_add(Duration::from_secs(seconds))?,
            sealed: None,
        })
    }

    pub(super) fn request(
        &self,
        encryption: &Encryption,
        target: &Url,
    ) -> Option<(Cookies, Arc<str>)> {
        let sealed = self.sealed.as_ref()?;
        let value = encryption.decrypt(sealed).ok()?;
        let cookies: Cookies = serde_json::from_str(&value).ok()?;
        cookies.header(target)?;
        Some((cookies, sealed.clone()))
    }
}

pub(super) fn session(identity: [u8; 32]) -> Option<Session> {
    let mut sessions = SESSIONS.lock().ok()?;
    let slot = if let Some(index) = sessions.iter().position(|(id, _)| *id == identity) {
        sessions.remove(index)?.1
    } else {
        let now = Instant::now();
        sessions.retain(|(_, slot)| {
            Arc::strong_count(slot) > 1
                || match slot.try_lock() {
                    Ok(state) => state.as_ref().is_some_and(|grant| grant.until > now),
                    Err(_) => true,
                }
        });
        while sessions.len() >= MAX_IDLE {
            let Some(pos) = sessions
                .iter()
                .position(|(_, value)| Arc::strong_count(value) == 1)
            else {
                break;
            };
            sessions.remove(pos);
        }
        Session::default()
    };
    sessions.push_back((identity, slot.clone()));
    Some(slot)
}

#[derive(Serialize, Deserialize)]
struct Cookie {
    name: String,
    value: String,
    path: String,
    domain: String,
    expires: Option<i64>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Cookies(Vec<Cookie>);

impl Cookies {
    // All requests stay on one configured origin. Apply RFC 6265 path
    // matching per request, including the path of a redirected resource.
    pub(super) fn header(&self, target: &Url) -> Option<HeaderValue> {
        let now = chrono::Utc::now().timestamp();
        let pairs = self
            .0
            .iter()
            .filter(|cookie| {
                cookie.expires.is_none_or(|expires| expires > now)
                    && target
                        .path()
                        .strip_prefix(&cookie.path)
                        .is_some_and(|rest| {
                            rest.is_empty() || rest.starts_with('/') || cookie.path.ends_with('/')
                        })
            })
            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
            .collect::<Vec<_>>();
        if pairs.is_empty() {
            return None;
        }
        let mut header = HeaderValue::from_str(&pairs.join("; ")).ok()?;
        header.set_sensitive(true);
        Some(header)
    }

    pub(super) fn update(&mut self, headers: &HeaderMap, source: &Url) {
        for raw in headers.get_all(header::SET_COOKIE) {
            let Ok(raw) = raw.to_str() else { continue };
            let Some(cookie) = Cookie::parse(raw, source) else {
                continue;
            };
            self.0.retain(|old| {
                old.name != cookie.name || old.path != cookie.path || old.domain != cookie.domain
            });
            if cookie
                .expires
                .is_none_or(|at| at > chrono::Utc::now().timestamp())
            {
                self.0.push(cookie);
            }
        }
        self.0
            .sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
    }
}

impl Cookie {
    fn parse(raw: &str, source: &Url) -> Option<Self> {
        let mut parts = raw.split(';').map(str::trim);
        let (name, value) = parts.next()?.split_once('=')?;
        let name = name.trim();
        reqwest::header::HeaderName::from_bytes(name.as_bytes()).ok()?;
        let host = source.host_str()?;
        let mut domain = host.to_ascii_lowercase();
        let mut path = source
            .path()
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .filter(|dir| !dir.is_empty())
            .unwrap_or("/");
        let mut expires = None;
        let mut age = None;
        for attribute in parts {
            let (field, raw) = attribute.split_once('=').unwrap_or((attribute, ""));
            let v = raw.trim();
            match field.trim().to_ascii_lowercase().as_str() {
                "secure" if source.scheme() != "https" => return None,
                "domain" if !v.is_empty() => {
                    let suffix = v.strip_prefix('.').unwrap_or(v).to_ascii_lowercase();
                    let parent = source.domain().is_some_and(|name| {
                        name.strip_suffix(&suffix)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                    });
                    if !host.eq_ignore_ascii_case(&suffix) && !parent {
                        return None;
                    }
                    domain = suffix;
                }
                "path" if v.starts_with('/') => path = v,
                "max-age" => {
                    if let Ok(seconds) = v.parse::<i64>() {
                        age = Some(chrono::Utc::now().timestamp().saturating_add(seconds));
                    }
                }
                "expires" => {
                    if let Ok(at) = chrono::DateTime::parse_from_rfc2822(v) {
                        expires = Some(at.timestamp());
                    }
                }
                _ => {}
            }
        }
        Some(Self {
            name: name.to_owned(),
            value: value.trim().to_owned(),
            path: path.to_owned(),
            domain,
            expires: age.or(expires),
        })
    }
}
