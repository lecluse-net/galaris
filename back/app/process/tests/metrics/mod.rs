use super::*;

#[test]
fn duration_window_drops_old_samples_before_aggregation() {
    let mut registry = Metrics::default();
    for n in 0..=WINDOW {
        registry.observe(key("process_run_duration_seconds", &[]), n as f64);
    }
    let snapshot = registry.snapshot();
    assert_eq!(
        snapshot["histograms"][0],
        json!({
            "name":"process_run_duration_seconds", "labels":{}, "count":10_000,
            "min":1.0, "max":10_000.0, "sum":50_005_000.0,
        })
    );
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_metrics_require_global_scope_and_separate_replayed_callbacks()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{sync::Arc, time::Duration};

    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;

    use crate::app::process::{
        external_callback::tests::{seed, send, serve},
        sharing_router::tests::{token, user},
    };
    use crate::core::{crypto::Encryption, params};

    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test",
    );
    let run = seed(&pool).await;
    // A distinct label isolates this series from concurrent callback tests.
    let engine = format!("fixture-{run}");
    sqlx::query(
        "UPDATE public.process_runs SET engine_code=$2::text, started_at=now()-interval '10 seconds',
            launch_snapshot=jsonb_build_object('workflow_id',$2::text) WHERE id=$1",
    )
    .bind(run).bind(&engine).execute(&pool).await?;
    let account = user(&pool, &engine, true).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let app = serve(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    })
    .await;
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let url = format!("{}/api/processes/metrics", app.base);
    let bearer = token(&account, &key);
    let get = || client.get(&url).bearer_auth(&bearer).send();
    assert_eq!(get().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(account.1)
    .execute(&pool)
    .await?;

    let body =
        json!({"event_id":"completed","status":"success","occurred_at":"2999-01-01T00:00:00Z"});
    let rejected = client
        .post(format!("{}/api/processes/runs/{run}/events", app.base))
        .bearer_auth("synthetic-wrong-token")
        .json(&body)
        .send()
        .await?;
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    for duplicate in [false, true] {
        let (status, response) = send(&app, run, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["duplicate"], duplicate);
    }
    let snapshot = get().await?.error_for_status()?.json::<Value>().await?;
    let series = |kind: &str| {
        snapshot[kind]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| {
                entry["labels"]["engine"] == engine || entry["labels"]["process_code"] == engine
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        series("counters"),
        vec![
            json!({"name":"process_callback_auth_failures_total","labels":{"engine":engine},"value":1.0}),
            json!({"name":"process_callback_duplicates_total","labels":{"engine":engine},"value":1.0}),
            json!({"name":"process_callbacks_total","labels":{"engine":engine,"status":"success"},"value":1.0}),
        ]
    );
    let histograms = series("histograms");
    assert_eq!(histograms.len(), 2);
    assert_eq!(
        histograms[0],
        json!({
            "name":"process_callback_delivery_seconds","labels":{"engine":engine},
            "count":1,"min":0.0,"max":0.0,"sum":0.0,
        })
    );
    assert_eq!(histograms[1]["name"], "process_run_duration_seconds");
    assert_eq!(histograms[1]["count"], 1);
    assert!(histograms[1]["min"].as_f64().unwrap() >= 9.0);
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1
         AND privilege_id=(SELECT id FROM public.privileges WHERE code='PROCESS_EDIT')",
    )
    .bind(account.1)
    .execute(&pool)
    .await?;
    assert_eq!(get().await?.status(), StatusCode::FORBIDDEN);
    Ok(())
}
