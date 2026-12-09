use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{ConnectInfo, MatchedPath, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, uri::Authority},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;
use sqlx::PgPool;
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::core::{http::ApiError, params, settings::Settings};

const PARAMETER: &str = "HTTP_RATE_LIMIT_PER_MINUTE";
const HARNESS_API: &str = "HARNESS_MANAGER_GALARIS_API_URL";
const WINDOW: Duration = Duration::from_secs(60);
const MAX_IPS_PER_ROUTE: usize = 16_384;
const MIN_SWEEP_INTERVAL: Duration = Duration::from_secs(1);
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(3);
const FORWARDED_FOR: &str = "x-forwarded-for";

#[derive(Clone)]
pub(crate) struct CoexistRateLimit(Arc<Mutex<Ledger>>, Arc<[String]>);

struct Ledger {
    quota: u64,
    maximum_ips: usize,
    endpoints: HashMap<String, Endpoint>,
    harness_host: Option<String>,
}

#[derive(Default)]
struct Endpoint {
    clients: HashMap<IpAddr, Bucket>,
    last_sweep: Option<Instant>,
}

struct Bucket {
    since: Instant,
    requests: u64,
}

impl CoexistRateLimit {
    fn new(quota: u64, maximum_ips: usize) -> Self {
        Self(
            Arc::new(Mutex::new(Ledger {
                quota,
                maximum_ips,
                endpoints: HashMap::new(),
                harness_host: None,
            })),
            Arc::from(["*".to_owned()]),
        )
    }

    pub(crate) async fn load(pool: &PgPool, settings: &Settings) -> Result<Self, Box<dyn std::error::Error>> {
        let (quota, harness_host) = read_policy(pool).await?;
        let mut limiter = Self::new(quota, MAX_IPS_PER_ROUTE);
        limiter.1 = allowed_hosts(settings).into();
        limiter.set_policy(quota, harness_host).map_err(|_| "HTTP policy state is unavailable")?;
        Ok(limiter)
    }

    pub(crate) async fn refresh(self, pool: PgPool, shutdown: CancellationToken) {
        let mut ticks = time::interval_at(time::Instant::now() + REFRESH_INTERVAL, REFRESH_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            let result = tokio::select! {
                _ = shutdown.cancelled() => return,
                result = time::timeout(REFRESH_TIMEOUT, read_policy(&pool)) => result,
            };
            match result {
                Ok(Ok((quota, harness_host))) => {
                    if self.set_policy(quota, harness_host).is_err() {
                        tracing::error!("Coexistence HTTP limiter state is unavailable");
                        return;
                    }
                }
                Ok(Err(_)) | Err(_) => {
                    tracing::warn!("HTTP policy refresh failed; retaining its previous value");
                }
            }
        }
    }

    fn set_policy(&self, quota: u64, harness_host: Option<String>) -> Result<(), ApiError> {
        let mut ledger = self.0.lock().map_err(|_| ApiError::internal())?;
        if ledger.quota != quota {
            // The previous limiter used the policy as part of the window key.
            ledger.quota = quota;
            ledger.endpoints.clear();
        }
        ledger.harness_host = harness_host;
        Ok(())
    }

    fn allows_host(&self, request: &Request) -> Result<bool, ApiError> {
        if self.1.iter().any(|pattern| pattern == "*") {
            return Ok(true);
        }
        let forwarded_host = request.headers().get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<Authority>().ok());
        let Some(host) = forwarded_host.as_ref().or_else(|| request.uri().authority()) else {
            return Ok(false);
        };
        let host = host.host().trim_matches(['[', ']']).to_ascii_lowercase();
        if self.1.iter().any(|pattern| host_matches(pattern, &host)) {
            return Ok(true);
        }
        let ledger = self.0.lock().map_err(|_| ApiError::internal())?;
        Ok(ledger.harness_host.as_deref() == Some(host.as_str()))
    }

    fn admit(&self, endpoint: &str, ip: IpAddr, now: Instant) -> Result<Option<(u64, u64)>, ApiError> {
        let mut ledger = self.0.lock().map_err(|_| ApiError::internal())?;
        let quota = ledger.quota;
        let maximum_ips = ledger.maximum_ips;
        let clients = match ledger.endpoints.get_mut(endpoint) {
            Some(clients) => clients,
            None => ledger.endpoints.entry(endpoint.to_owned()).or_default(),
        };
        Ok(clients
            .admit(ip, now, quota, maximum_ips)
            .map(|retry| (quota, retry)))
    }

    pub(crate) async fn enforce(
        State(limiter): State<Self>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        endpoint: MatchedPath,
        request: Request,
        next: Next,
    ) -> Result<Response, ApiError> {
        if !limiter.allows_host(&request)? {
            return Ok((StatusCode::BAD_REQUEST, "Invalid host header").into_response());
        }
        let path = endpoint.as_str();
        // A container-local healthcheck should not exhaust the public proxy quota
        // or become unhealthy solely because an operator has set a low limit.
        if peer.ip().is_loopback()
            && !request.headers().contains_key(FORWARDED_FOR)
            && matches!(path, "/api/health/live" | "/api/health/ready")
        {
            return Ok(next.run(request).await);
        }
        let ip = client_ip(request.headers(), peer.ip());
        match limiter.admit(path, ip, Instant::now())? {
            None => Ok(next.run(request).await),
            Some((quota, retry)) => {
                let mut response = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({"error": format!("Rate limit exceeded: {quota} per 1 minute")})),
                )
                    .into_response();
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from(retry));
                Ok(response)
            }
        }
    }
}

impl Endpoint {
    fn admit(&mut self, ip: IpAddr, now: Instant, quota: u64, maximum_ips: usize) -> Option<u64> {
        if self.clients.len() >= maximum_ips && !self.clients.contains_key(&ip) {
            // An address flood must not allocate indefinitely or force a full
            // sweep of the endpoint's counters on every rejected request.
            if self
                .last_sweep
                .is_none_or(|last| now.saturating_duration_since(last) >= MIN_SWEEP_INTERVAL)
            {
                self.clients
                    .retain(|_, entry| now.saturating_duration_since(entry.since) < WINDOW);
                self.last_sweep = Some(now);
            }
            if self.clients.len() >= maximum_ips {
                return Some(WINDOW.as_secs());
            }
        }

        let counter = self.clients.entry(ip).or_insert(Bucket {
            since: now,
            requests: 0,
        });
        let elapsed = now.saturating_duration_since(counter.since);
        if elapsed >= WINDOW {
            counter.since = now;
            counter.requests = 0;
        }
        if counter.requests >= quota {
            let remaining = WINDOW.saturating_sub(elapsed);
            return Some((remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)).max(1));
        }
        counter.requests += 1;
        None
    }
}

async fn read_quota(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let stored = params::stored_value(pool, PARAMETER).await?;
    Ok(params::normalized_runtime_value(PARAMETER, stored.as_deref())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1_000))
}

async fn read_policy(pool: &PgPool) -> Result<(u64, Option<String>), sqlx::Error> {
    let (quota, harness) = tokio::try_join!(read_quota(pool), params::stored_value(pool, HARNESS_API))?;
    Ok((quota, harness.as_deref().and_then(url_host)))
}

fn url_host(value: &str) -> Option<String> {
    reqwest::Url::parse(value.trim()).ok().and_then(|url| {
        url.host_str().map(|host| host.trim_matches(['[', ']']).to_ascii_lowercase())
    })
}

fn host_matches(pattern: &str, host: &str) -> bool {
    pattern == host || pattern.strip_prefix('*').is_some_and(|suffix| {
        suffix.starts_with('.') && host.len() > suffix.len() && host.ends_with(suffix)
    })
}

fn allowed_hosts(settings: &Settings) -> Vec<String> {
    let mut hosts = vec!["localhost".to_owned(), "127.0.0.1".to_owned(), "backend".to_owned()];
    if settings.is_dev() {
        hosts.push("*".to_owned());
    }
    let app = settings.app_name.trim().to_ascii_lowercase();
    if !app.is_empty() {
        hosts.extend([format!("{app}-back"), format!("{app}-front")]);
    }
    hosts.extend(url_host(&settings.app_host));
    if let Ok(aliases) = std::env::var("BACK_ALLOWED_HOSTS") {
        hosts.extend(aliases.split(',').map(str::trim).filter(|alias| !alias.is_empty()).map(str::to_ascii_lowercase));
    }
    hosts
}

fn client_ip(headers: &HeaderMap, peer: IpAddr) -> IpAddr {
    // Both configured public proxies replace this header with one address.
    // The Rust listener itself has no published port.
    let values = headers.get_all(FORWARDED_FOR);
    let mut values = values.iter();
    let ip = values
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<IpAddr>().ok());
    match (ip, values.next()) {
        (Some(ip), None) => ip.to_canonical(),
        _ => peer.to_canonical(),
    }
}

#[cfg(test)]
mod tests;
