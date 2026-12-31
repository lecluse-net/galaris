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
    agent_avatar_routes()
        .merge(app::agent::management_read::routes())
        .merge(app::inference::call_router::routes())
        .merge(crate::core::authorize::identity_routes())
}

#[test]
fn user_events_collect_account_and_team_invalidations_once() {
    use crate::core::{store::Invalidation, user::lifecycle};
    subscribe_agent_events();
    subscribe_agent_events();
    let account = lifecycle::account_invalidations();
    assert_eq!(account.len(), 3);
    for expected in [
        Invalidation::tables(&["users", "agent_groups"]),
        Invalidation::listeners(&["agents", "agent_teams"]),
        Invalidation::listeners(&["connections", "connection_params"]),
    ] {
        assert!(account.contains(&expected));
    }
    assert_eq!(lifecycle::membership_invalidations(false), [Invalidation::tables(&["agent_teams"])]);
    assert_eq!(lifecycle::membership_invalidations(true), [
        Invalidation::tables(&["agent_groups"]),
        Invalidation::tables(&["agent_teams"]),
    ]);
}

#[test]
fn active_catalogue_is_usable_without_querying_or_exporting_private_settings() {
    let codes = crate::modules::ACTIVE
        .iter()
        .flat_map(|module| module.privileges.iter().copied());
    let access = authorize::accessors::render("parameters-ts", codes, params::access_policies()).unwrap();
    assert!(!access.contains(params::AUTH_SECRET_KEY));
}
