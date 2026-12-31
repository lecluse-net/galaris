#[test]
fn cold_start_builds_the_first_worker_http_client() {
    // Other tests can initialize the process-wide TLS provider before this one.
    const CHILD: &str = "GALARIS_TEST_COLD_START";
    if env::var_os(CHILD).is_none() {
        let test = std::thread::current();
        let result = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", test.name().unwrap()])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && output.contains("1 passed"),
            "{output}{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    configure_runtime(tracing::Level::WARN);
    reqwest::Client::builder().no_proxy().build().unwrap();
}

fn portrait_test_routes() -> axum::Router<AppState> {
    app::agent::avatar::routes()
        .merge(app::agent::management_read::routes())
        .merge(app::inference::call_router::routes())
        .merge(core::user::routes())
}
