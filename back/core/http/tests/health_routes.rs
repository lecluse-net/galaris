use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use galaris_http::{Check, Readiness, router};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[tokio::test]
async fn health_contract_observes_runtime_without_coupling_liveness_to_database() {
    let readiness = Arc::new(AtomicU8::new(0));
    let probe_calls = Arc::new(AtomicU8::new(0));
    let http = router({
        let readiness = readiness.clone();
        let probe_calls = probe_calls.clone();
        move || {
            probe_calls.fetch_add(1, Ordering::Relaxed);
            let stage = readiness.load(Ordering::Relaxed);
            async move {
                Readiness {
                    checks: BTreeMap::from([
                        ("database".into(), Check::new(stage != 2, true, 0)),
                        ("optional".into(), Check::new(stage == 0, false, 1)),
                    ]),
                    loop_lag: Duration::from_millis(100),
                    monitor_age: Duration::from_millis(500),
                }
            }
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (release, released) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, http)
            .with_graceful_shutdown(async { let _ = released.await; })
            .await
            .unwrap();
    });
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();

    for (stage, status, code) in [
        (0, "ready", StatusCode::OK),
        (1, "degraded", StatusCode::OK),
        (2, "not_ready", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        readiness.store(stage, Ordering::Relaxed);
        for endpoint in ["/api/health", "/api/health/live"] {
            let response = client.get(format!("{base}{endpoint}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["x-content-type-options"], "nosniff");
            assert_eq!(response.json::<Value>().await.unwrap(), json!({"status":"ok"}));
        }
        assert_eq!(probe_calls.load(Ordering::Relaxed), stage);
        let response = client.get(format!("{base}/api/health/ready")).send().await.unwrap();
        assert_eq!(response.status(), code);
        assert_eq!(response.json::<Value>().await.unwrap(), json!({
            "status": status,
            "checks": {
                "database": {"status": if stage == 2 { "error" } else { "ok" }, "critical": true, "restarts": 0},
                "optional": {"status": if stage == 0 { "ok" } else { "error" }, "critical": false, "restarts": 1},
            },
            "loop_lag_seconds": 0.1,
            "monitor_age_seconds": 0.5,
        }));
    }

    let response = client.post(format!("{base}/api/health/ready")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()["allow"], "GET");
    assert_eq!(probe_calls.load(Ordering::Relaxed), 3);

    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
    assert!(client.get(format!("{base}/api/health")).send().await.is_err());
}
