//! Per-process HTTP timings through response headers. Only router templates are keys.
mod resources;
use std::{
    collections::BTreeMap,
    fmt::Write,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{extract::{MatchedPath, Request}, middleware::Next, response::Response};
use sqlx::PgPool;

const BOUNDS: [u64; 12] = [10, 25, 50, 100, 250, 500, 1000, 2000, 5000, 10000, 30000, 60000];

#[derive(Default, Clone)]
struct Timing {
    count: u64,
    errors: u64,
    total: Duration,
    buckets: [u64; BOUNDS.len()],
}

impl Timing {
    fn record(&mut self, elapsed: Duration, error: bool) {
        self.count += 1;
        self.errors += u64::from(error);
        self.total += elapsed;
        for (limit, bucket) in BOUNDS.iter().zip(&mut self.buckets) {
            *bucket += u64::from(elapsed <= Duration::from_millis(*limit));
        }
    }


}

type Routes = BTreeMap<(&'static str, String), Timing>;
static ROUTES: LazyLock<Mutex<Routes>> = LazyLock::new(Mutex::default);

pub(crate) async fn observe(request: Request, next: Next) -> Response {
    let Some(path) = request.extensions().get::<MatchedPath>() else {
        return next.run(request).await;
    };
    let method = match request.method().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        _ => "OTHER",
    };
    let key = (method, path.as_str().to_owned());
    let start = Instant::now();
    let response = next.run(request).await;
    let elapsed = start.elapsed();
    if let Ok(mut routes) = ROUTES.lock() {
        routes.entry(key).or_default().record(elapsed, response.status().is_server_error());
    }
    response
}

pub(crate) async fn render(pool: &PgPool) -> String {
    let snapshot = ROUTES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let open = pool.size();
    let idle = pool.num_idle();
    let mut out = format!("# TYPE galaris_db_connections gauge\ngalaris_db_connections {open}\n# TYPE galaris_db_idle gauge\ngalaris_db_idle {idle}\n# TYPE galaris_http_duration_seconds histogram\n");
    for ((method, path), t) in &snapshot {
        let labels = format!("method={method:?},route={path:?}");
        for (ms, count) in BOUNDS.iter().zip(t.buckets) {
            writeln!(out, "galaris_http_duration_seconds_bucket{{{labels},le=\"{}\"}} {count}", *ms as f64 / 1000.0).unwrap();
        }
        writeln!(out, "galaris_http_duration_seconds_bucket{{{labels},le=\"+Inf\"}} {}", t.count).unwrap();
        writeln!(out, "galaris_http_duration_seconds_sum{{{labels}}} {}", t.total.as_secs_f64()).unwrap();
        writeln!(out, "galaris_http_duration_seconds_count{{{labels}}} {}", t.count).unwrap();
    }
    out.push_str("# TYPE galaris_http_server_errors_total counter\n");
    for ((method, path), t) in snapshot {
        writeln!(out, "galaris_http_server_errors_total{{method={method:?},route={path:?}}} {}", t.errors).unwrap();
    }
    resources::append(&mut out, pool).await;
    out
}

#[test]
fn performance_distinguishes_rare_slow_calls_and_overflow() {
    let mut timing = Timing::default();
    for _ in 0..19 {
        timing.record(Duration::from_secs(1), false);
    }
    timing.record(Duration::from_secs(70), true);
    assert_eq!(timing.count, 20);
    assert_eq!(timing.errors, 1);
    for (limit, count) in BOUNDS.iter().zip(timing.buckets) {
        assert_eq!(count, if *limit < 1000 { 0 } else { 19 });
    }
}
