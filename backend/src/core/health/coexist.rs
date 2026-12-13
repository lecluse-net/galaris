use super::{Check, Readiness, Runtime, Status, database_ready};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use reqwest::{Client, header::HOST, redirect::Policy};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::Instant};

const PYTHON_READINESS: &str = "http://python-back:8000/api/health/ready";
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MIN_PROBE_INTERVAL: Duration = Duration::from_secs(1);
const MAX_REPORT_BYTES: usize = 32 * 1024;

#[derive(Clone)]
struct PythonProbe {
    client: Client,
    last: Arc<Mutex<Option<Observation>>>,
}

struct Observation {
    at: Instant,
    report: Option<Readiness>,
}

impl PythonProbe {
    async fn report(&self) -> Option<Readiness> {
        // All internal requests share one Python rate-limit bucket. Coalesce
        // concurrent probes and expire the observation shortly after completion.
        let mut last = self.last.lock().await;
        if let Some(observation) = last
            .as_ref()
            .filter(|observation| observation.at.elapsed() < MIN_PROBE_INTERVAL)
        {
            return observation.report.clone();
        }
        let report = python_report(&self.client).await;
        *last = Some(Observation {
            at: Instant::now(),
            report: report.clone(),
        });
        report
    }
}

pub(crate) fn routes(pool: PgPool, runtime: Runtime) -> Result<Router, reqwest::Error> {
    // Reqwest initializes TLS even for this HTTP-only probe.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(PROBE_TIMEOUT)
        .build()?;
    let python = PythonProbe {
        client,
        last: Arc::default(),
    };
    Ok(super::public_routes().with_state((pool.clone(), runtime.clone())).merge(
        Router::new()
            .route("/internal/health/coexist/ready", get(ready))
            .with_state((pool, runtime, python)),
    ))
}

async fn ready(
    State((pool, runtime, python)): State<(PgPool, Runtime, PythonProbe)>,
) -> (StatusCode, Json<Readiness>) {
    let (database, python) = tokio::join!(database_ready(&pool), python.report());
    let report = combine(runtime.report(database), python);
    (report.status_code(), Json(report))
}

async fn python_report(client: &Client) -> Option<Readiness> {
    // Transport uses the Compose service name; Python's local probe accepts localhost.
    let mut response = client
        .get(PYTHON_READINESS)
        .header(HOST, "localhost")
        .send()
        .await
        .ok()?;
    let status = response.status();
    if !matches!(status, StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE) {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_REPORT_BYTES - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let report: Readiness = serde_json::from_slice(&body).ok()?;
    (report.status_code() == status).then_some(report)
}

fn combine(mut rust: Readiness, python: Option<Readiness>) -> Readiness {
    let python_status = python
        .as_ref()
        .map_or(Status::NotReady, |report| report.status);
    rust.status = rust.status.max(python_status);
    let rust_checks = std::mem::take(&mut rust.checks);
    if let Some(python) = python {
        rust.checks = python.checks;
        rust.loop_lag_seconds = rust.loop_lag_seconds.max(python.loop_lag_seconds);
        rust.monitor_age_seconds = rust.monitor_age_seconds.max(python.monitor_age_seconds);
    }
    rust.checks.extend(
        rust_checks
            .into_iter()
            .map(|(name, check)| (format!("rust_{name}"), check)),
    );
    rust.checks.insert(
        "python_backend".into(),
        Check::new(python_status != Status::NotReady, true),
    );
    rust
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degraded_python_does_not_hide_rust_failure_or_its_own_diagnostics() {
        let report = |status, name: &str| Readiness {
            status,
            checks: [(name.to_owned(), Check::new(status == Status::Ready, false))].into(),
            loop_lag_seconds: 0.0,
            monitor_age_seconds: 0.0,
        };
        let python = || Some(report(Status::Degraded, "optional_worker"));
        let degraded = combine(report(Status::Ready, "database"), python());
        assert!(degraded.status == Status::Degraded);
        assert_eq!(degraded.status_code(), StatusCode::OK);
        assert!(!degraded.checks["optional_worker"].ok());
        assert!(degraded.checks["rust_database"].ok());
        assert!(degraded.checks["python_backend"].ok());

        for unavailable in [
            combine(report(Status::NotReady, "database"), python()),
            combine(report(Status::Ready, "database"), None),
        ] {
            assert_eq!(unavailable.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        }
    }
}
