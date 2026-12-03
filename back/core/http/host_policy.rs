//! Trusted HTTP authorities, including the live harness API alias.

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use galaris_database::PgPool;
use reqwest::Url;
use tokio::sync::Semaphore;

struct Policy {
    allow_all: bool,
    configured: Vec<String>,
    database: PgPool,
    dynamic_lookup: Semaphore,
}

pub(crate) fn apply(routes: Router, database: PgPool) -> Router {
    let name = std::env::var("APP_NAME").unwrap_or_else(|_| "galaris".to_owned());
    let extras = std::env::var("BACK_ALLOWED_HOSTS").unwrap_or_default();
    let mut configured = vec!["localhost".into(), "127.0.0.1".into(), "backend".into()];
    if !name.trim().is_empty() {
        configured.extend([
            format!("{}-back", name.trim()),
            format!("{}-front", name.trim()),
        ]);
    }
    if let Some(host) = public_host(&std::env::var("APP_HOST").unwrap_or_default()) {
        configured.push(host);
    }
    configured.extend(
        extras
            .split(',')
            .map(str::trim)
            .filter(|rule| !rule.is_empty())
            .map(str::to_ascii_lowercase),
    );
    let allow_all = std::env::var("APP_ENV").as_deref() == Ok("dev")
        || configured.iter().any(|rule| rule == "*");
    routes.layer(middleware::from_fn_with_state(
        Arc::new(Policy {
            allow_all,
            configured,
            database,
            dynamic_lookup: Semaphore::new(1),
        }),
        guard,
    ))
}

fn host_name(host: &str) -> String {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .to_ascii_lowercase()
}

fn public_host(url: &str) -> Option<String> {
    Some(host_name(Url::parse(url.trim()).ok()?.host_str()?))
}

fn allows(rule: &str, host: &str) -> bool {
    if let Some(suffix) = rule.strip_prefix('*') {
        return suffix.starts_with('.')
            && host
                .strip_suffix(suffix)
                .is_some_and(|prefix| !prefix.is_empty());
    }
    host == host_name(rule)
}

async fn guard(State(policy): State<Arc<Policy>>, request: Request, next: Next) -> Response {
    if policy.allow_all {
        return next.run(request).await;
    }
    let headers = request.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.contains([',', '@']) && headers.get_all(header::HOST).iter().count() == 1
        })
        .and_then(|value| value.parse::<Authority>().ok())
        .map(|authority| host_name(authority.host()));
    let Some(host) = host else {
        return (StatusCode::BAD_REQUEST, "Invalid host header").into_response();
    };
    if policy.configured.iter().any(|rule| allows(rule, &host)) {
        return next.run(request).await;
    }
    // Unknown names may match the live alias. Bound that check separately so
    // untrusted names cannot occupy all ordinary PostgreSQL read connections.
    let allowed = tokio::time::timeout(Duration::from_secs(1), async {
        let _slot = policy.dynamic_lookup.acquire().await.ok()?;
        let mut connection = policy.database.acquire().await.ok()?;
        let url = galaris_params::harness_manager_api_url(&mut connection)
            .await
            .ok()??;
        Some(public_host(&url).as_deref() == Some(host.as_str()))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false);
    if allowed {
        next.run(request).await
    } else {
        (StatusCode::BAD_REQUEST, "Invalid host header").into_response()
    }
}
