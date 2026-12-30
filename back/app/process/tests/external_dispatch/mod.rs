use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use futures_util::FutureExt;
use sqlx::PgPool;
use tokio::sync::Notify;

use super::*;

#[cfg(target_os = "linux")]
mod file_revocation;
mod retry;

#[derive(Default)]
struct StartResponse {
    callback: Option<Value>,
    missing_receipt: bool,
}

#[derive(Clone, Default)]
struct Provider {
    discoveries: Arc<AtomicUsize>,
    starts: Arc<AtomicUsize>,
    pause: Arc<AtomicBool>,
    paused: Arc<Notify>,
    release: Arc<Notify>,
    next_start: Arc<Mutex<StartResponse>>,
    workflow: String,
}

async fn discover(
    State(provider): State<Provider>,
    Path(workflow): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    assert_eq!(headers["x-n8n-api-key"], "synthetic-dispatch-key");
    if provider.discoveries.fetch_add(1, Ordering::SeqCst) == 0 {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    if provider.pause.swap(false, Ordering::SeqCst) {
        provider.paused.notify_one();
        provider.release.notified().await;
    }
    Ok(Json(json!({"id":workflow,"name":"Synthetic","nodes":[{
        "type":"n8n-nodes-base.webhook","parameters":{"path":"intake","httpMethod":"POST"}
    }]})))
}

async fn webhook(
    State(provider): State<Provider>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Json<Value> {
    provider.starts.fetch_add(1, Ordering::SeqCst);
    let response = std::mem::take(&mut *provider.next_start.lock().unwrap());
    if input["count"] == 2 {
        let file = &input["files"][0];
        assert_eq!(file["slot"], "evidence");
        assert_eq!(file["filename"], "Synthetic shared document");
        assert!(file.get("uri").is_none());
        assert!(!input.to_string().contains("document://"));
    } else {
        assert_eq!(input, json!({"count":1}));
    }
    assert!(headers.get("x-n8n-api-key").is_none());
    let run = headers["x-galaris-run-id"].to_str().unwrap();
    assert!(
        headers["x-galaris-callback-url"]
            .to_str()
            .unwrap()
            .ends_with(&format!("/runs/{run}/events"))
    );
    assert!(!headers["idempotency-key"].is_empty());
    let secret = headers["x-galaris-callback-token"].to_str().unwrap();
    if let Some(event) = response.callback {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(headers["x-galaris-callback-url"].to_str().unwrap())
            .bearer_auth(secret)
            .json(&event)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    if !response.missing_receipt {
        Json(
            json!({"executionId":format!("execution-{run}"),"diagnostic":format!("synthetic-dispatch-key {secret}")}),
        )
    } else {
        // The workflow may have started, but the reply cannot identify it.
        Json(json!({"ok":true}))
    }
}

async fn execution(State(provider): State<Provider>, Path(id): Path<String>) -> Json<Value> {
    Json(json!({"id":id,"workflowId":provider.workflow,"status":"success"}))
}

async fn duplicate(pool: &PgPool, original: Uuid, patch: Value) -> (Uuid, i32) {
    let run = Uuid::new_v4();
    let job = sqlx::query_scalar(
        "WITH copy AS (
            INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,
                engine_code,correlation_id,callback_token,input,launch_snapshot)
            SELECT $2,process_id,launcher_agent_id,requester_user_id,'n8n',
                $2::uuid::text,'callback-'||$2::uuid::text,input,launch_snapshot || $3::jsonb
            FROM public.process_runs WHERE id=$1 RETURNING id
         ) INSERT INTO public.process_start_jobs(run_id) SELECT id FROM copy RETURNING id",
    )
    .bind(original)
    .bind(run)
    .bind(patch)
    .fetch_one(pool)
    .await
    .unwrap();
    (run, job)
}

async fn outcome(pool: &PgPool, id: Uuid) -> (String, String, i32) {
    sqlx::query_as(
        "SELECT r.status,j.status,j.attempts FROM public.process_runs r
         JOIN public.process_start_jobs j ON j.run_id=r.id WHERE r.id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

// Deliver the callback through the real HTTP router before the synthetic
// provider returns from its POST. A late start reply must never reopen a run.
async fn terminal_before_start_reply(
    state: &AppState,
    provider: &Provider,
    callback: &str,
    original: Uuid,
) {
    let pool = &state.pool;
    for status in ["success", "error", "cancelled"] {
        for missing_receipt in [false, true] {
            let (run, job) = duplicate(pool, original, json!({})).await;
            let remote = format!("callback-execution-{run}");
            let output = json!({"result":status,"run":run});
            let error =
                (status == "error").then(|| json!({"code":"provider","message":"Synthetic error"}));
            *provider.next_start.lock().unwrap() = StartResponse {
                callback: Some(json!({
                    "event_id":"terminal","status":status,"engine_run_id":remote,
                    "output":output,"error":error
                })),
                missing_receipt,
            };
            let before = provider.starts.load(Ordering::SeqCst);
            assert!(dispatch(state, callback, job).await.unwrap());
            assert!(!dispatch(state, callback, job).await.unwrap());
            assert_eq!(provider.starts.load(Ordering::SeqCst), before + 1);
            assert_eq!(outcome(pool, run).await, (status.into(), "done".into(), 1));
            let saved: (String, Value, Option<String>, Option<String>) = sqlx::query_as(
                "SELECT engine_run_id,output,error_code,error_message FROM process_runs WHERE id=$1",
            )
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(
                saved,
                (
                    remote,
                    output,
                    (status == "error").then(|| "provider".into()),
                    (status == "error").then(|| "Synthetic error".into()),
                ),
                "terminal callback {status}, missing receipt {missing_receipt}"
            );
            let events: Vec<String> = sqlx::query_scalar(
                "SELECT event_type FROM process_run_events
                 WHERE run_id=$1 AND source='galaris' AND payload->>'status_preserved'=$2",
            )
            .bind(run)
            .bind(status)
            .fetch_all(pool)
            .await
            .unwrap();
            assert_eq!(
                events,
                [if missing_receipt {
                    "engine.start.failed"
                } else {
                    "engine.start.accepted"
                }]
            );
            sqlx::query("DELETE FROM process_runs WHERE id=$1")
                .bind(run)
                .execute(pool)
                .await
                .unwrap();
        }
    }
}

pub(in crate::app::process) async fn verify(
    state: &AppState,
    agent: i32,
    owner: (i32, i32),
    definition: i32,
    workflow: &str,
    (base, token): (&str, &str),
) {
    let pool = &state.pool;
    let (run,job):(Uuid,i32)=sqlx::query_as(
        "SELECT r.id,j.id FROM public.process_runs r JOIN public.process_start_jobs j ON j.run_id=r.id
         WHERE r.launcher_agent_id=$1 AND r.requester_user_id=$2 AND r.process_id=$3 AND r.idempotency_key='first'
         AND r.launch_snapshot->>'workflow_id'=$4"
    ).bind(agent).bind(owner.0).bind(definition).bind(workflow).fetch_one(pool).await.unwrap();
    let provider = Provider {
        workflow: workflow.into(),
        ..Provider::default()
    };
    let routes = Router::new()
        .route("/api/v1/workflows/{workflow}", get(discover))
        .route("/api/v1/executions/{execution}", get(execution))
        .route("/webhook/intake", post(webhook))
        .with_state(provider.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let callback = base.strip_suffix("/api/processes").unwrap();
    let key = state
        .encryption
        .as_deref()
        .unwrap()
        .encrypt("synthetic-dispatch-key");
    let settings = [
        ("PROCESS_N8N_BASE_URL", address.as_str()),
        ("PROCESS_N8N_API_TOKEN", key.as_str()),
        ("PROCESS_N8N_WEBHOOK_BASE_URL", address.as_str()),
        ("PROCESS_N8N_WEBHOOK_AUTH_TOKEN", ""),
        ("PROCESS_GALARIS_BASE_URL", callback),
        (
            "PROCESS_N8N_CALLBACK_AUTH_HEADER",
            "X-Galaris-Callback-Token",
        ),
        ("PROCESS_START_MAX_RETRIES", "2"),
        ("PROCESS_START_RETRY_BACKOFF_SECONDS", "60"),
        ("PROCESS_START_TIMEOUT_SECONDS", "5"),
    ];
    let names = settings.map(|(key, _)| key);
    let original = params::stored_values_in(pool, &names).await.unwrap();
    let checks = std::panic::AssertUnwindSafe(async {
        for (name, value) in settings {
            sqlx::query("INSERT INTO public.params(name,value) VALUES($1,$2)
               ON CONFLICT(name) DO UPDATE SET value=excluded.value")
                .bind(name).bind(value).execute(pool).await.unwrap();
        }
        let start=|id|dispatch(state,callback,id);
        assert!(start(job).await.unwrap());
        assert_eq!(outcome(pool,run).await,("queued".into(),"pending".into(),1));
        assert!(!start(job).await.unwrap());
        assert_eq!(provider.starts.load(Ordering::SeqCst),0);
        sqlx::query("UPDATE public.process_start_jobs SET available_at=now() WHERE id=$1")
            .bind(job).execute(pool).await.unwrap();
        let (a,b)=tokio::join!(start(job),start(job));
        assert_ne!(a.unwrap(),b.unwrap());
        assert_eq!(outcome(pool,run).await,("running".into(),"done".into(),2));
        let (remote,raw,secret):(String,Value,String)=sqlx::query_as(
            "SELECT engine_run_id,raw_snapshot,callback_token FROM public.process_runs WHERE id=$1"
        ).bind(run).fetch_one(pool).await.unwrap();
        assert_eq!(remote,format!("execution-{run}"));
        assert!(!raw.to_string().contains(&secret));
        assert!(!raw.to_string().contains("synthetic-dispatch-key"));
        assert_eq!(provider.starts.load(Ordering::SeqCst),1);

        let (lost,job)=duplicate(pool,run,json!({})).await;
        provider.next_start.lock().unwrap().missing_receipt = true;
        assert!(start(job).await.unwrap());
        assert_eq!(outcome(pool,lost).await,("unknown".into(),"failed".into(),1));
        assert!(!start(job).await.unwrap());
        let client=reqwest::Client::builder().no_proxy().build().unwrap();
        let refresh=||client.post(format!("{base}/runs/{lost}/refresh")).bearer_auth(token).send();
        let unknown=refresh().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(unknown["status"],"unknown");
        client.post(format!("{base}/runs/{lost}/events")).bearer_auth(format!("callback-{lost}"))
            .json(&json!({"event_id":"discovered","status":"running","engine_run_id":format!("late-{lost}")}))
            .send().await.unwrap().error_for_status().unwrap();
        let settled=refresh().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(settled["status"],"success");

        let (early,job)=duplicate(pool,run,json!({})).await;
        provider.next_start.lock().unwrap().callback =
            Some(json!({"event_id":"early","status":"waiting","output":{"progress":42}}));
        assert!(start(job).await.unwrap());
        assert_eq!(outcome(pool,early).await,("waiting".into(),"done".into(),1));
        let (remote,progress):(String,Value)=sqlx::query_as(
            "SELECT engine_run_id,output FROM public.process_runs WHERE id=$1"
        ).bind(early).fetch_one(pool).await.unwrap();
        assert_eq!(remote,format!("execution-{early}"));
        assert_eq!(progress,json!({"progress":42}));
        let polled=client.post(format!("{base}/runs/{early}/refresh")).bearer_auth(token)
            .send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(polled["status"],"success");

        let (expired,job)=duplicate(pool,run,json!({})).await;
        sqlx::query("UPDATE public.process_start_jobs SET locked_at=now()-interval '2 minutes',attempts=1 WHERE id=$1")
            .bind(job).execute(pool).await.unwrap();
        assert!(start(job).await.unwrap());
        assert_eq!(outcome(pool,expired).await,("unknown".into(),"failed".into(),1));
        let (future,job)=duplicate(pool,run,json!({"version":2})).await;
        let child=crate::app::process::external_callback::tests::leased_wait(pool,future).await.unwrap();
        assert!(start(job).await.is_err());
        assert_eq!(outcome(pool,future).await,("error".into(),"failed".into(),1));
        sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1")
            .bind(child).execute(pool).await.unwrap();
        client.post(format!("{base}/runs/{future}/refresh")).bearer_auth(token)
            .send().await.unwrap().error_for_status().unwrap();
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT await_resolved_at IS NOT NULL FROM public.process_runs WHERE id=$1"
        ).bind(future).fetch_one(pool).await.unwrap());
        let (denied,job)=duplicate(pool,run,json!({"external_dispatch_role_id":-1})).await;
        assert!(start(job).await.unwrap());
        assert_eq!(outcome(pool,denied).await,("error".into(),"failed".into(),1));
        assert_eq!(provider.starts.load(Ordering::SeqCst),3);
        assert_eq!(provider.discoveries.load(Ordering::SeqCst),4);

        let (cancelled,job)=duplicate(pool,run,json!({})).await;
        provider.pause.store(true,Ordering::SeqCst);
        let (started,stopped)=tokio::join!(start(job),async {
            tokio::time::timeout(std::time::Duration::from_secs(3),provider.paused.notified()).await.unwrap();
            let response=client.post(format!("{base}/runs/{cancelled}/cancel")).bearer_auth(token)
                .send().await.unwrap();
            provider.release.notify_one();
            response.error_for_status().unwrap().json::<Value>().await.unwrap()
        });
        assert!(started.unwrap());
        assert_eq!(stopped["status"],"cancelled");
        assert_eq!(outcome(pool,cancelled).await,("cancelled".into(),"cancelled".into(),1));
        assert!(!start(job).await.unwrap());
        assert_eq!(provider.starts.load(Ordering::SeqCst),3);

        let (rotated,job)=duplicate(pool,run,json!({})).await;
        provider.pause.store(true,Ordering::SeqCst);
        let (processed,())=tokio::join!(start(job), async {
            tokio::time::timeout(std::time::Duration::from_secs(3),provider.paused.notified()).await.unwrap();
            sqlx::query("UPDATE public.params SET value='X-Synthetic-Header' WHERE name='PROCESS_N8N_CALLBACK_AUTH_HEADER'")
                .execute(pool).await.unwrap();
            provider.release.notify_one();
        });
        assert!(processed.unwrap());
        assert_eq!(outcome(pool,rotated).await,("error".into(),"failed".into(),1));
        assert_eq!(provider.starts.load(Ordering::SeqCst),3);
        sqlx::query("UPDATE public.params SET value='X-Galaris-Callback-Token' WHERE name='PROCESS_N8N_CALLBACK_AUTH_HEADER'")
            .execute(pool).await.unwrap();

        let settled=client.post(format!("{base}/runs/{run}/refresh")).bearer_auth(token)
            .send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(settled["status"],"success");
        terminal_before_start_reply(state, &provider, callback, run).await;
        #[cfg(target_os = "linux")]
        file_revocation::verify(state,&provider,agent,workflow,base,token).await;
        #[cfg(target_os = "linux")]
        Box::pin(shared_document(state,agent,owner.1,workflow,base,token)).await;
        retry::verify(state,&provider,owner,(base,token),rotated,cancelled).await;
        sqlx::query("DELETE FROM public.process_runs WHERE id=ANY($1)")
            .bind(&[lost,early,expired,future,denied,cancelled,rotated][..]).execute(pool).await.unwrap();
    }).catch_unwind().await;
    server.abort();
    for name in names {
        if let Some(value) = original.get(name) {
            sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
                .bind(name)
                .bind(value)
                .execute(pool)
                .await
                .unwrap();
        } else {
            sqlx::query("DELETE FROM public.params WHERE name=$1")
                .bind(name)
                .execute(pool)
                .await
                .unwrap();
        }
    }
    if let Err(panic) = checks {
        std::panic::resume_unwind(panic);
    }
}

#[cfg(target_os = "linux")]
async fn shared_document(
    state: &AppState,
    agent: i32,
    role: i32,
    workflow: &str,
    base: &str,
    token: &str,
) {
    let pool = &state.pool;
    let id = Uuid::new_v4();
    sqlx::query("WITH access AS (
        INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $3,id FROM privileges WHERE code='DOCUMENT_ACCESS' ON CONFLICT DO NOTHING
    ), share AS (
        INSERT INTO share_configs(id,resource_kind) VALUES ($1,'document') RETURNING id
    )
    INSERT INTO documents(id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content)
    SELECT id,id,'document','Synthetic shared document','native',id::text,'synthetic',$2,
        '<p>Committed attachment</p>' FROM share")
        .bind(id).bind(agent).bind(role).execute(pool).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let start = || {
        client.post(format!("{base}/runs")).bearer_auth(token)
        .json(&json!({"workflow_id":workflow,"agent_id":agent,"idempotency_key":"calendar-trigger:".repeat(23),
            "input":{"count":2},"files":[{"uri":format!("document://{id}"),"slot":"evidence"}]})).send()
    };
    let receipt = start()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let run: Uuid = serde_json::from_value(receipt["run_id"].clone()).unwrap();
    let (job, secret, slot): (i32, String, String) = sqlx::query_as(
        "SELECT j.id,r.callback_token,r.launch_snapshot#>>'{files,0,id}' FROM process_runs r
         JOIN process_start_jobs j ON j.run_id=r.id WHERE r.id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        dispatch(state, base.strip_suffix("/api/processes").unwrap(), job)
            .await
            .unwrap()
    );
    assert_eq!(outcome(pool, run).await.0, "running");
    let get = || {
        client
            .get(format!("{base}/runs/{run}/files/{slot}"))
            .bearer_auth(&secret)
            .send()
    };
    let response = get().await.unwrap().error_for_status().unwrap();
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("Committed attachment")
    );
    sqlx::query(
        "DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(
        SELECT id FROM privileges WHERE code='DOCUMENT_ACCESS')",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(get().await.unwrap().status(), StatusCode::FORBIDDEN);
    let replay = start()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(replay["run_id"], receipt["run_id"]);
    assert_eq!(replay["deduplicated"], true);
    sqlx::query("DELETE FROM process_runs WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
}
