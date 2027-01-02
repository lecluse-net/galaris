use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    extract::Query,
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::FutureExt;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::process::{
        external_cancel,
        run_router::tests::seed_run,
        sharing_router::tests::{token, user},
    },
    core::crypto::Encryption,
};

#[derive(Clone)]
struct Provider {
    pool: PgPool,
    calls: Arc<AtomicUsize>,
    discovery: Arc<tokio::sync::Barrier>,
    agent: i32,
    outsider: i32,
}

async fn execution(
    State(provider): State<Provider>,
    Path(execution): Path<String>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let attempts = provider.calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(headers["x-n8n-api-key"], "synthetic-engine-key");
    // Imported executions use the workflow suffix before a local run exists.
    // Ordinary fixtures use the workflow registered by seed_run.
    let workflow: Option<String> = sqlx::query_scalar(
        "SELECT d.engine_process_id FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.engine_code='n8n' AND r.engine_run_id=$1",
    )
    .bind(&execution)
    .fetch_optional(&provider.pool)
    .await
    .unwrap();
    if execution.starts_with("import-") {
        // Hold both discoveries at the external boundary. Without this
        // rendezvous the second request may just read the committed winner.
        assert!(
            workflow.is_none(),
            "a settled import must use the local run"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), provider.discovery.wait())
            .await
            .expect("both importers must observe the missing run before either can write");
    }
    let workflow = workflow.unwrap_or_else(|| execution.split_once('-').unwrap().1.to_owned());
    if execution.starts_with("mismatch-") {
        return Json(
            json!({"id":execution,"workflowId":"unrelated","status":"success",
            "data":{"resultData":{"lastNodeExecuted":"unrelated"}}}),
        )
        .into_response();
    }
    if execution.starts_with("absent-") {
        return Json(json!({"id":execution,"status":"success"})).into_response();
    }
    if query["includeData"] == "false" {
        if execution.starts_with("precallback-") {
            sqlx::query(
                "UPDATE public.process_runs SET status='success',finished_at=clock_timestamp(),
                         output=$1 WHERE engine_code='n8n' AND engine_run_id=$2",
            )
            .bind(json!({"winner":"preflight callback"}))
            .bind(&execution)
            .execute(&provider.pool)
            .await
            .unwrap();
        }
        let status = if execution.starts_with("finished-") {
            "success"
        } else {
            "running"
        };
        return Json(json!({"id":execution,"workflowId":workflow,"status":status})).into_response();
    }
    assert_eq!(query["includeData"], "true");
    match execution.split('-').next().unwrap(){
        "active" => {
            let imported: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.process_runs WHERE engine_code='n8n' AND engine_run_id=$1)"
            ).bind(&execution).fetch_one(&provider.pool).await.unwrap();
            if !imported {
                return Json(json!({"id":execution,"workflowId":execution.trim_start_matches("active-"),"status":"running"})).into_response();
            }
        }
        "41" if attempts < 2=>return (StatusCode::SERVICE_UNAVAILABLE,"private provider diagnostics").into_response(),
        "43"=>{
            // A callback wins while the execution poll is in flight.
            sqlx::query("UPDATE public.process_runs SET status='cancelled',finished_at=clock_timestamp(),output=$1 WHERE engine_code='n8n' AND engine_run_id=$2")
                .bind(json!({"winner":"callback"})).bind(&execution).execute(&provider.pool).await.unwrap();
        }
        "44"=>{
            sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2")
                .bind(provider.outsider).bind(provider.agent).execute(&provider.pool).await.unwrap();
        }
        "45"=>return Json(json!({"id":execution,"workflowId":workflow,"status":"error","data":{"resultData":{"error":{
            "name":"NodeFailure","message":"Failed synthetic-engine-key","node":{"name":"Invoice"}
        }}}})).into_response(),
        _=>{}
    }
    Json(
        json!({"id":execution,"workflowId":workflow,"status":"success","token":"redact-this","data":{"resultData":{
            "lastNodeExecuted":"Receipt","runData":{"Receipt":[{"data":{"main":[[{"json":{
                "total":42,"callback_token":"redact-this","message":"synthetic-engine-key"
            }}]]}}]}
        }}}),
    )
    .into_response()
}

async fn set(pool: &PgPool, key: &str, value: Option<&str>) {
    sqlx::query("INSERT INTO public.params(name,value) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(key).bind(value).execute(pool).await.unwrap();
}

async fn fixture(pool: &PgPool, agent: i32, work: Uuid, execution: &str) -> Uuid {
    let (_, run) = seed_run(pool, agent, work, false).await;
    sqlx::query("UPDATE public.process_runs SET engine_code='n8n',engine_run_id=$2,started_at=now(),engine_metadata='{}' WHERE id=$1")
        .bind(run).bind(format!("{execution}-{run}")).execute(pool).await.unwrap();
    run
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive n8n parameters"]
async fn postgres_process_n8n_refresh_and_cancel_revalidate_access_and_preserve_terminal_runs() {
    exercise(Scenario::Lifecycle).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive n8n parameters"]
async fn postgres_process_n8n_refresh_retries_work_after_lease_release() {
    exercise(Scenario::LeasedWait).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive n8n parameters"]
async fn postgres_process_n8n_cancel_retries_work_after_lease_release() {
    exercise(Scenario::CancelLeasedWait).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive n8n parameters"]
async fn postgres_process_n8n_cancel_preserves_uncertain_permit() {
    exercise(Scenario::CancelPermit).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and exclusive n8n parameters"]
async fn postgres_process_n8n_monitor_recovers_interrupted_work() {
    exercise(Scenario::Monitor).await;
}

enum Scenario {
    Lifecycle,
    LeasedWait,
    CancelLeasedWait,
    CancelPermit,
    Monitor,
}

async fn exercise(scenario: Scenario) {
    crate::subscribe_process_events();
    let _settings = crate::external_provider_fixture::EXTERNAL_SETTINGS.lock().await;
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let marker = Uuid::new_v4();
    let owner = user(&pool, &format!("poll-owner-{marker}"), false).await;
    let outsider = user(&pool, &format!("poll-other-{marker}"), false).await;
    let denied = user(&pool, &format!("poll-denied-{marker}"), false).await;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT r.id,p.id FROM public.roles r,public.privileges p WHERE r.id IN ($1,$2) AND p.code='PROCESS_LAUNCH'")
        .bind(owner.1).bind(outsider.1).execute(&pool).await.unwrap();
    let agent:i32=sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id"
    ).bind(format!("poll-{marker}")).bind(owner.0).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'Fixture',false,0,$2)",
    )
    .bind(marker)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let remote = Router::new()
        .route("/api/v1/executions/{execution}", get(execution))
        .with_state(Provider {
            pool: pool.clone(),
            discovery: Arc::new(tokio::sync::Barrier::new(2)),
            calls: calls.clone(),
            agent,
            outsider: outsider.0,
        })
        .merge(external_cancel::mock(pool.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let remote_url = format!("http://{}", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });
    const URL: &str = "PROCESS_N8N_BASE_URL";
    const KEY: &str = "PROCESS_N8N_API_TOKEN";
    let settings = [URL, KEY, MAX_FAILURES];
    let original = params::stored_values_in(&pool, &settings).await.unwrap();
    set(&pool, URL, Some(&remote_url)).await;
    set(
        &pool,
        KEY,
        Some(&encryption.encrypt("synthetic-engine-key")),
    )
    .await;
    set(&pool, MAX_FAILURES, Some("2")).await;
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let app = crate::app::process::routes().with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/processes", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let checks = std::panic::AssertUnwindSafe(async {
        if matches!(scenario, Scenario::Monitor) {
            let id = fixture(&pool,agent,marker,"leased").await;
            crate::app::process::external_worker::monitor::tests::verify(&state, id, &calls).await;
            let unrelated = fixture(&pool,agent,marker,"mismatch").await;
            crate::app::process::external_worker::monitor::tests::verify_unrelated(&state, unrelated).await;
            return;
        }
        if matches!(scenario, Scenario::CancelLeasedWait) {
            let cancel = fixture(&pool,agent,marker,"lease-51").await;
            external_cancel::verify_lease(&pool, &client, &base, cancel, &token(&owner, &key)).await;
            return;
        }
        if matches!(scenario, Scenario::CancelPermit) {
            let cancel = fixture(&pool,agent,marker,"permit-51").await;
            external_cancel::verify_permit(&pool, &client, &base, cancel, &token(&owner, &key)).await;
            return;
        }
        let refresh = |id: Uuid, who| {
            client
                .post(format!("{base}/runs/{id}/refresh"))
                .bearer_auth(token(who, &key))
                .send()
        };
        if matches!(scenario, Scenario::LeasedWait) {
            use crate::app::process::external_callback::tests::{leased_wait, seed_permit};
            let run = fixture(&pool, agent, marker, "leased").await;
            let child = leased_wait(&pool, run).await.unwrap();
            let permit = seed_permit(&pool, run, "outcome_unknown", "synthetic-ciphertext").await;
            let first = refresh(run, &owner).await.unwrap();
            assert_eq!(first.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let (status, output, pending): (String, Option<Value>, bool) = sqlx::query_as(
                "SELECT status,output,await_resolved_at IS NULL FROM public.process_runs WHERE id=$1"
            ).bind(run).fetch_one(&pool).await.unwrap();
            assert_eq!(status, "success", "the Work lease must not roll back n8n success");
            assert_eq!(output.unwrap()["total"], 42);
            assert!(pending);
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT status='completed' AND encrypted_receipt IS NOT NULL AND encrypted_arguments IS NULL
                 FROM public.service_action_authorizations WHERE id=$1"
            ).bind(permit).fetch_one(&pool).await.unwrap());
            sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1")
                .bind(child).execute(&pool).await.unwrap();
            for _ in 0..2 {
                let result = refresh(run, &owner).await.unwrap().error_for_status().unwrap()
                    .json::<Value>().await.unwrap();
                assert_eq!(result["status"], "success");
                assert_eq!(result["output"]["total"], 42);
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT r.await_resolved_at IS NOT NULL AND c.status='SUCCESS' AND NOT c.paused
                   AND NOT p.paused AND p.data->>'collab_rounds'='1'
                   AND (SELECT count(*) FROM public.process_run_events
                        WHERE run_id=r.id AND event_type='engine.refresh')=1
                 FROM public.process_runs r JOIN public.work c ON c.id=r.await_work_id
                 JOIN public.work p ON p.id=c.parent_id WHERE r.id=$1"
            ).bind(run).fetch_one(&pool).await.unwrap());
            return;
        }
        let run = fixture(&pool, agent, marker, "41").await;
        assert_eq!(
            refresh(run, &denied).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            refresh(run, &outsider).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let (_, unsupported) = seed_run(&pool, agent, marker, false).await;
        assert_eq!(
            refresh(unsupported, &owner).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        for attempt in 1..=2 {
            let failure = refresh(run, &owner).await.unwrap();
            assert_eq!(failure.status(), StatusCode::BAD_GATEWAY);
            assert!(!failure.text().await.unwrap().contains("private provider"));
            let (status, metadata): (String, Value) =
                sqlx::query_as("SELECT status,engine_metadata FROM public.process_runs WHERE id=$1")
                    .bind(run)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(status, if attempt == 1 { "running" } else { "unknown" });
            assert_eq!(metadata["refresh_failures"], attempt);
            assert_eq!(metadata["observation_degraded"], attempt == 2);
            assert!(metadata["next_refresh_at"].is_string());
        }
        let read = |id| {
            let response = refresh(id, &owner);
            async move {
                response
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };
        let queued = fixture(&pool, agent, marker, "queued").await;
        sqlx::query("UPDATE public.process_runs SET status='queued',engine_run_id=NULL,started_at=NULL WHERE id=$1")
            .bind(queued).execute(&pool).await.unwrap();
        assert_eq!(read(queued).await["status"],"queued");
        let collecting = fixture(&pool, agent, marker, "collecting").await;
        sqlx::query("UPDATE public.process_runs SET status='waiting',engine_metadata=$2 WHERE id=$1")
            .bind(collecting).bind(json!({"input_preparation":{"status":"collecting"}})).execute(&pool).await.unwrap();
        assert_eq!(read(collecting).await["status"],"waiting");
        assert_eq!(calls.load(Ordering::SeqCst),2);
        let completed = read(run).await;
        assert_eq!(completed["status"], "success");
        assert_eq!(
            completed["output"],
            json!({"total":42,"message":"***","callback_token":"***"})
        );
        assert_eq!(completed["engine_metadata"]["refresh_failures"], 0);
        assert!(completed["engine_metadata"]["next_refresh_at"].is_null());
        assert!(completed["error_code"].is_null());
        assert!(completed.get("raw_snapshot").is_none());
        assert_eq!(read(run).await, completed);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let (raw,events):(Value,Value)=sqlx::query_as(
            "SELECT raw_snapshot,(SELECT jsonb_agg(payload) FROM public.process_run_events WHERE run_id=$1) FROM public.process_runs WHERE id=$1"
        ).bind(run).fetch_one(&pool).await.unwrap();
        assert_eq!(raw["id"], format!("41-{run}"));
        for value in [raw, events] {
            assert!(!value.to_string().contains("redact-this"));
            assert!(!value.to_string().contains("synthetic-engine-key"));
        }
        for kind in ["mismatch", "absent"] {
            let unrelated = fixture(&pool, agent, marker, kind).await;
            let failure = refresh(unrelated, &owner).await.unwrap();
            assert_eq!(failure.status(), StatusCode::BAD_GATEWAY);
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT status='unknown' AND output->>'answer'='42' AND raw_snapshot->>'opaque'='true'
                   AND engine_metadata->>'last_refresh_error_code'='invalid_response'
                   AND NOT EXISTS (SELECT FROM public.process_run_events
                       WHERE run_id=$1 AND event_type='engine.refresh')
                 FROM public.process_runs WHERE id=$1"
            ).bind(unrelated).fetch_one(&pool).await.unwrap());
        }
        let race = fixture(&pool, agent, marker, "43").await;
        let winner = read(race).await;
        assert_eq!(winner["status"], "cancelled");
        assert_eq!(winner["output"], json!({"winner":"callback"}));
        let failed = read(fixture(&pool, agent, marker, "45").await).await;
        assert_eq!(failed["error_message"], "Failed ***");
        assert_eq!(failed["engine_metadata"]["failed_node"], "Invoice");
        let revoked = fixture(&pool, agent, marker, "44").await;
        assert_eq!(
            refresh(revoked, &owner).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM public.process_runs WHERE id=$1")
                .bind(revoked)
                .fetch_one(&pool)
                .await
                .unwrap(),
            "running"
        );
        sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2")
            .bind(owner.0)
            .bind(agent)
            .execute(&pool)
            .await
            .unwrap();
        let cancel = fixture(&pool, agent, marker, "51").await;
        external_cancel::verify(
            &pool,
            &client,
            &base,
            cancel,
            &token(&owner, &key),
            &token(&outsider, &key),
            &token(&denied, &key),
        )
        .await;
        crate::app::process::external_sync::verify(
            &pool, &client, &base, agent, &calls,
            [&token(&owner, &key), &token(&outsider, &key), &token(&denied, &key)],
        ).await;
    }).catch_unwind().await;
    server.abort();
    provider.abort();
    for setting in settings {
        if let Some(value) = original.get(setting) {
            set(&pool, setting, value.as_deref()).await;
        } else {
            sqlx::query("DELETE FROM public.params WHERE name=$1")
                .bind(setting)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    if let Err(failure) = checks {
        std::panic::resume_unwind(failure);
    }
    sqlx::query("DELETE FROM public.process_runs WHERE work_id=$1")
        .bind(marker)
        .execute(&pool)
        .await
        .unwrap();
}
