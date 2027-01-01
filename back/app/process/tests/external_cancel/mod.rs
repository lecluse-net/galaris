use super::*;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

static LEASE_CALLS: AtomicUsize = AtomicUsize::new(0);
static UNRELATED_STOPS: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static DISPATCHED: Notify = Notify::const_new();
static RELEASE: Notify = Notify::const_new();

pub(in crate::app::process) fn mock(pool: PgPool) -> Router {
    Router::new()
        .route("/api/v1/executions/{execution}/stop", post(stop))
        .with_state(pool)
}

async fn stop(
    State(pool): State<PgPool>,
    Path(execution): Path<String>,
    headers: HeaderMap,
) -> Response {
    if matches!(
        execution.split('-').next(),
        Some("mismatch" | "absent" | "finished" | "precallback")
    ) {
        UNRELATED_STOPS.fetch_add(1, Ordering::SeqCst);
    }
    if headers
        .get("x-n8n-api-key")
        .is_none_or(|v| v != "synthetic-engine-key")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.process_runs WHERE engine_code='n8n' AND engine_run_id=$1",
    )
    .bind(&execution)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "cancelling");
    if execution.starts_with("lease-") {
        LEASE_CALLS.fetch_add(1, Ordering::SeqCst);
    }
    if execution.starts_with("overlap-") && CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
        DISPATCHED.notify_one();
        RELEASE.notified().await;
    }
    if execution.starts_with("unsupported-") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if execution.starts_with("offline-") {
        return (StatusCode::BAD_GATEWAY, "synthetic-private-diagnostic").into_response();
    }
    if execution.starts_with("ack-") {
        return Json(json!({"id":execution})).into_response();
    }
    if execution.starts_with("wrongstop-") {
        return Json(json!({"id":execution,"workflowId":"unrelated","status":"stopped"}))
            .into_response();
    }
    if execution.starts_with("revoke-") {
        sqlx::query(
            "UPDATE public.agents a SET deleted_at=clock_timestamp()
             FROM public.process_runs r WHERE r.engine_code='n8n' AND r.engine_run_id=$1
               AND a.id=r.launcher_agent_id AND a.code=$1",
        )
        .bind(&execution)
        .execute(&pool)
        .await
        .unwrap();
    }
    if execution.starts_with("race-") {
        // This would block if the Process transaction spanned provider I/O.
        sqlx::query(
            r#"UPDATE public.process_runs SET status='success',finished_at=clock_timestamp(),
                    output='{"receipt":42}',engine_metadata='{"winner":"callback"}'
             WHERE engine_code='n8n' AND engine_run_id=$1"#,
        )
        .bind(&execution)
        .execute(&pool)
        .await
        .unwrap();
    }
    Json(json!({"id": execution, "status": "stopped"})).into_response()
}

async fn fixture(pool: &PgPool, original: Uuid, kind: &str, status: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_runs(id, process_id, launcher_agent_id, engine_code,
            engine_run_id, correlation_id, callback_token, status)
         SELECT $2, process_id, launcher_agent_id, 'n8n', $3, $2::uuid::text, $2::uuid::text, $4
         FROM public.process_runs WHERE id=$1",
    )
    .bind(original)
    .bind(id)
    .bind(format!("{kind}-{id}"))
    .bind(status)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub(in crate::app::process) async fn verify(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    owner: &str,
    outsider: &str,
    denied: &str,
) {
    let cancel = |id: Uuid, token: &str| {
        client
            .post(format!("{base}/runs/{id}/cancel"))
            .bearer_auth(token)
            .send()
    };
    let result = |id| {
        let response = cancel(id, owner);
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
    assert_eq!(
        cancel(run, denied).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        cancel(run, outsider).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let response = result(run).await;
    assert_eq!(response["status"], "cancelled");
    assert_eq!(response["service_code"], "n8n");
    assert_eq!(response["engine_metadata"]["remote_may_continue"], false);
    assert!(response.get("callback_token").is_none());
    assert!(response.get("raw_snapshot").is_none());
    assert!(response["finished_at"].is_string());
    assert_eq!(result(run).await["finished_at"], response["finished_at"]);
    let events: Vec<String> = sqlx::query_scalar(
        "SELECT event_type FROM public.process_run_events WHERE run_id=$1 AND event_type IN
         ('engine.cancel.requested','engine.cancel.confirmed') ORDER BY id",
    )
    .bind(run)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        events,
        ["engine.cancel.requested", "engine.cancel.confirmed"]
    );

    // Keep the first transport in flight until the second HTTP request
    // returns. The duplicate must neither block on I/O nor issue another stop.
    let overlap = fixture(pool, run, "overlap", "running").await;
    let (first, duplicate) = tokio::join!(result(overlap), async {
        tokio::time::timeout(std::time::Duration::from_secs(5), DISPATCHED.notified())
            .await
            .unwrap();
        let duplicate = result(overlap).await;
        RELEASE.notify_one();
        duplicate
    });
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(first["status"], "cancelled");
    assert_eq!(duplicate["status"], "cancelling");
    assert!(duplicate.get("execution_state").is_none());

    // An interrupted owner leaves a private lease. Advancing its expiration
    // in the fixture exercises takeover without relying on wall-clock sleeps.
    let interrupted = fixture(pool, run, "interrupted", "cancelling").await;
    sqlx::query(
        "UPDATE public.process_runs SET execution_state=jsonb_build_object(
                 'external_cancel_until',0,'other',42) WHERE id=$1",
    )
    .bind(interrupted)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(result(interrupted).await["status"], "cancelled");
    let remaining: Value =
        sqlx::query_scalar("SELECT execution_state FROM public.process_runs WHERE id=$1")
            .bind(interrupted)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(remaining, json!({"other":42}));

    let race = fixture(pool, run, "race", "running").await;
    let winner = result(race).await;
    assert_eq!(winner["status"], "success");
    assert_eq!(winner["output"], json!({"receipt":42}));
    assert_eq!(winner["engine_metadata"], json!({"winner":"callback"}));

    // The launcher is no longer in scope by the time the remote stop returns.
    let revoked = fixture(pool, run, "revoke", "running").await;
    let agent: i32 = sqlx::query_scalar(
        "WITH launcher AS (
            INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
            SELECT r.engine_run_id,a.user_id,a.title_id,'Synthetic','Temporary'
            FROM public.process_runs r JOIN public.agents a ON r.launcher_agent_id=a.id
            WHERE r.id=$1 RETURNING id
         )
         UPDATE public.process_runs SET launcher_agent_id=(SELECT id FROM launcher)
         WHERE id=$1 RETURNING launcher_agent_id",
    )
    .bind(revoked)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        cancel(revoked, owner).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let after: String = sqlx::query_scalar("SELECT status FROM public.process_runs WHERE id=$1")
        .bind(revoked)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(after, "cancelling");

    let ack = fixture(pool, run, "ack", "running").await;
    let pending = result(ack).await;
    assert_eq!(pending["status"], "cancelling");
    assert!(pending["finished_at"].is_null());

    let unsupported = fixture(pool, run, "unsupported", "running").await;
    let local = result(unsupported).await;
    assert_eq!(local["status"], "cancelled");
    assert_eq!(local["engine_metadata"]["remote_may_continue"], true);

    let untracked = fixture(pool, run, "unknown", "running").await;
    sqlx::query("UPDATE public.process_runs SET engine_run_id=NULL WHERE id=$1")
        .bind(untracked)
        .execute(pool)
        .await
        .unwrap();
    let local = result(untracked).await;
    assert_eq!(local["status"], "cancelled");
    assert_eq!(local["engine_metadata"]["remote_may_continue"], true);

    let foreign = fixture(pool, run, "other", "running").await;
    sqlx::query("UPDATE public.process_runs SET engine_code='synthetic' WHERE id=$1")
        .bind(foreign)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        cancel(foreign, owner).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let offline = fixture(pool, run, "offline", "running").await;
    let failed = cancel(offline, owner).await.unwrap();
    assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
    assert!(
        !failed
            .text()
            .await
            .unwrap()
            .contains("synthetic-private-diagnostic")
    );
    let status: String = sqlx::query_scalar("SELECT status FROM public.process_runs WHERE id=$1")
        .bind(offline)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(status, "cancelling");

    let queued = fixture(pool, run, "queued", "queued").await;
    sqlx::query("INSERT INTO public.process_start_jobs(run_id,status) VALUES($1,'pending')")
        .bind(queued)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(result(queued).await["status"], "cancelled");
    let job: String =
        sqlx::query_scalar("SELECT status FROM public.process_start_jobs WHERE run_id=$1")
            .bind(queued)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(job, "cancelled");
    let collecting = fixture(pool, run, "input", "waiting").await;
    sqlx::query(r#"UPDATE public.process_runs SET engine_metadata='{"input_preparation":{"status":"collecting"}}' WHERE id=$1"#)
        .bind(collecting).execute(pool).await.unwrap();
    assert_eq!(result(collecting).await["status"], "cancelled");
    let local_events: Vec<String> = sqlx::query_scalar(
        "SELECT event_type FROM public.process_run_events WHERE run_id IN ($1,$2) ORDER BY id",
    )
    .bind(queued)
    .bind(collecting)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(local_events, ["run.cancelled", "run.inputs.cancelled"]);

    let mut ids = vec![
        overlap,
        interrupted,
        race,
        revoked,
        ack,
        unsupported,
        untracked,
        foreign,
        offline,
        queued,
        collecting,
    ];
    for kind in ["mismatch", "absent", "wrongstop"] {
        let unrelated = fixture(pool, run, kind, "running").await;
        ids.push(unrelated);
        assert_eq!(
            cancel(unrelated, owner).await.unwrap().status(),
            StatusCode::BAD_GATEWAY
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT status='cancelling' AND output IS NULL AND raw_snapshot IS NULL
               AND NOT EXISTS (SELECT FROM public.process_run_events
                   WHERE run_id=$1 AND event_type='engine.cancel.confirmed')
             FROM public.process_runs WHERE id=$1"
            )
            .bind(unrelated)
            .fetch_one(pool)
            .await
            .unwrap()
        );
    }
    let finished = fixture(pool, run, "finished", "running").await;
    let completed = result(finished).await;
    assert_eq!(completed["status"], "success");
    assert_eq!(completed["output"]["total"], 42);
    let callback = fixture(pool, run, "precallback", "running").await;
    let winner = result(callback).await;
    assert_eq!(winner["status"], "success");
    assert_eq!(winner["output"]["winner"], "preflight callback");
    ids.extend([finished, callback]);
    assert_eq!(UNRELATED_STOPS.load(Ordering::SeqCst), 0);
    sqlx::query("DELETE FROM public.process_run_events WHERE run_id=ANY($1)")
        .bind(&ids[..])
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.process_runs WHERE id=ANY($1)")
        .bind(&ids[..])
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.agents WHERE id=$1")
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
}

pub(in crate::app::process) async fn verify_lease(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    owner: &str,
) {
    use crate::app::process::external_callback::tests::leased_wait;
    let child = leased_wait(pool, run).await.unwrap();
    let cancel = || {
        client
            .post(format!("{base}/runs/{run}/cancel"))
            .bearer_auth(owner)
            .send()
    };
    assert_eq!(
        cancel().await.unwrap().status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let (status, pending): (String, bool) = sqlx::query_as(
        "SELECT status,await_resolved_at IS NULL FROM public.process_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        status, "cancelled",
        "a Work lease must not roll back a confirmed stop"
    );
    assert!(pending);
    sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1")
        .bind(child)
        .execute(pool)
        .await
        .unwrap();
    for _ in 0..2 {
        let reply = cancel()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(reply["status"], "cancelled");
    }
    assert_eq!(LEASE_CALLS.load(Ordering::SeqCst), 1);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.await_resolved_at IS NOT NULL AND c.status='ERROR' AND NOT c.paused
           AND NOT p.paused AND p.data->>'collab_rounds'='1'
           AND (SELECT count(*) FROM public.process_run_events
                WHERE run_id=r.id AND event_type='engine.cancel.confirmed')=1
         FROM public.process_runs r JOIN public.work c ON c.id=r.await_work_id
         JOIN public.work p ON p.id=c.parent_id WHERE r.id=$1"
        )
        .bind(run)
        .fetch_one(pool)
        .await
        .unwrap()
    );
}

pub(in crate::app::process) async fn verify_permit(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    owner: &str,
) {
    use crate::app::process::external_callback::tests::seed_permit;
    sqlx::query("UPDATE public.process_runs SET status='unknown',engine_run_id=NULL WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    let unsupported = fixture(pool, run, "unsupported", "running").await;
    let confirmed = fixture(pool, run, "confirmed", "running").await;
    for id in [run, unsupported, confirmed] {
        let permit = seed_permit(pool, id, "outcome_unknown", "synthetic-ciphertext").await;
        for _ in 0..2 {
            let reply = client
                .post(format!("{base}/runs/{id}/cancel"))
                .bearer_auth(owner)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(reply["status"], "cancelled");
            assert_eq!(
                reply["engine_metadata"]["remote_may_continue"],
                id != confirmed
            );
        }
        let receipt: (String, bool, bool) = sqlx::query_as(
            "SELECT status, encrypted_receipt IS NOT NULL, encrypted_arguments IS NOT NULL
             FROM public.service_action_authorizations WHERE id=$1",
        )
        .bind(permit)
        .fetch_one(pool)
        .await
        .unwrap();
        if id == confirmed {
            assert_eq!(receipt, ("failed".into(), true, false));
        } else {
            assert_eq!(receipt, ("outcome_unknown".into(), false, true));
        }
    }
    sqlx::query("DELETE FROM public.process_runs WHERE id IN ($1,$2)")
        .bind(unsupported)
        .bind(confirmed)
        .execute(pool)
        .await
        .unwrap();
}
