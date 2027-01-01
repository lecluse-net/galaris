use super::*;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

pub(in crate::app::process) struct Server {
    pub(in crate::app::process) base: String,
    client: reqwest::Client,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(in crate::app::process) async fn serve(state: AppState) -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = routes().merge(metrics::routes()).with_state(state);
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    Server { base, client, task }
}

pub(in crate::app::process) async fn seed(pool: &PgPool) -> Uuid {
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let run = Uuid::new_v4();
    sqlx::query(
        "WITH owner AS (
            INSERT INTO public.users(email,hashed_password,is_active)
            VALUES($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
         agent AS (
            INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
            SELECT $2,owner.id,title.id,'Synthetic','Process' FROM owner,title RETURNING id
         ), config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id
         ), service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($2,'Synthetic','','{}') RETURNING id
         ), definition AS (
            INSERT INTO public.process_definitions(service_id,engine_process_id,label,share_id,share_kind)
            SELECT service.id,$2,'Synthetic',config.id,'process' FROM service,config RETURNING id
         )
         INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
            correlation_id,callback_token,launch_snapshot)
         SELECT $3,definition.id,agent.id,'n8n',$2,$4,'{}' FROM definition,agent"
    ).bind(format!("callback-{run}@example.invalid")).bind(format!("callback-{run}"))
    .bind(run).bind(format!("test-{run}")).execute(pool).await.unwrap();
    run
}

fn post_event(app: &Server, run: Uuid, body: Value) -> reqwest::RequestBuilder {
    app.client
        .post(format!("{}/api/processes/runs/{run}/events", app.base))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
}

pub(in crate::app::process) async fn send(
    app: &Server,
    run: Uuid,
    body: Value,
) -> (StatusCode, Value) {
    let response = post_event(app, run, body)
        .bearer_auth(format!("test-{run}"))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_callback_serializes_redelivery_and_preserves_terminal_projection() {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let app = serve(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    })
    .await;
    let run = seed(&pool).await;
    let start = json!({"event_id":"first","status":"running","occurred_at":"2026-01-03T11:03:00"});
    let auth = "X-Galaris-Callback-Token";
    let token = format!("test-{run}");
    for request in [
        post_event(&app, run, start.clone()),
        post_event(&app, run, start.clone())
            .bearer_auth(&token)
            .header(auth, "wrong"),
    ] {
        assert_eq!(
            request.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        send(&app, Uuid::new_v4(), start.clone()).await.0,
        StatusCode::NOT_FOUND
    );
    for invalid in [
        json!({"event_id":"","status":"success"}),
        json!({"event_id":"first","status":"queued"}),
        json!({"event_id":"first","status":"success","occurred_at":"bad"}),
    ] {
        assert_eq!(
            send(&app, run, invalid).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let first = post_event(&app, run, start)
        .header(auth, &token)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let body = json!({"event_id":"complete","status":"error","engine_run_id":"remote",
        "output":{"report":"original","callback_token":"hidden"},
        "error":{"code":"provider","message":"Synthetic error"}});
    let (a, b) = tokio::join!(send(&app, run, body.clone()), send(&app, run, body));
    for (status, response) in [&a, &b] {
        assert_eq!(*status, StatusCode::OK, "{response}");
        assert_eq!(response["status"], "error");
        assert_eq!(response["run_id"], run.to_string());
    }
    assert_ne!(a.1["duplicate"], b.1["duplicate"]);
    let snapshot = || {
        sqlx::query_scalar::<_, Value>("SELECT to_jsonb(r) FROM public.process_runs r WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
    };
    let original = snapshot().await.unwrap();
    assert_eq!(
        original["output"],
        json!({"report":"original","callback_token":"***"})
    );
    assert_eq!(original["engine_run_id"], "remote");
    assert_eq!(original["error_code"], "provider");
    assert_eq!(original["error_message"], "Synthetic error");
    for key in ["started_at", "finished_at"] {
        assert!(original[key].is_string());
    }
    for (event, status) in [
        ("complete", "success"),
        ("late", "success"),
        ("later", "error"),
    ] {
        let (http,response)=send(&app,run,json!({"event_id":event,"status":status,"engine_run_id":"other","output":{},"error":{"code":"late","message":"late"}})).await;
        assert_eq!(http, StatusCode::OK);
        assert_eq!(response["duplicate"], event == "complete");
        assert_eq!(response["status"], "error");
    }
    assert_eq!(snapshot().await.unwrap(), original);
    let journal:Value=sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(e) ORDER BY id) FROM public.process_run_events e WHERE run_id=$1")
        .bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(journal.as_array().unwrap().len(), 8);
    assert!(!journal.to_string().contains("hidden"));
    assert_eq!(journal[1]["payload"]["from"], "queued");
    assert_eq!(journal[3]["payload"]["accepted"], true);
    assert_eq!(journal[5]["payload"]["accepted"], false);
    assert_eq!(journal[7]["payload"]["accepted"], false);

    let native = seed(&pool).await;
    sqlx::query("UPDATE public.process_runs SET engine_code='galaris' WHERE id=$1")
        .bind(native)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(
            &app,
            native,
            json!({"event_id":"forbidden","status":"success"})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

pub(in crate::app::process) async fn leased_wait(
    pool: &PgPool,
    run: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let parent = Uuid::new_v4();
    let child = Uuid::new_v4();
    sqlx::query(
        "WITH parent AS (
            INSERT INTO public.work(id,agent_id,label,status,ai,cost,paused,data)
            SELECT $2,launcher_agent_id,'Waiting','DISPATCH',true,0,true,$4
            FROM public.process_runs WHERE id=$1 RETURNING id,agent_id
         ), child AS (
            INSERT INTO public.work(id,agent_id,label,status,ai,cost,paused,parent_id,
                                    source_work_id,data,lease_token)
            SELECT $3,agent_id,'Await','DISPATCH',false,0,true,id,id,$5,gen_random_uuid()
            FROM parent RETURNING id
         )
         UPDATE public.process_runs SET await_work_id=child.id FROM child WHERE process_runs.id=$1",
    )
    .bind(run)
    .bind(parent)
    .bind(child)
    .bind(json!({"pause_reasons":["await"]}))
    .bind(json!({"pause_reasons":["await"],"awaiting_reply":{"kind":"process","run_id":run}}))
    .execute(pool)
    .await?;
    Ok(child)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_callback_retries_only_the_wait_after_work_lease_release()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let run = seed(&pool).await;
    let app = serve(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    })
    .await;
    let child = leased_wait(&pool, run).await?;
    let event = json!({"event_id":"result","status":"success","output":{"report":"synthetic"}});
    assert_eq!(
        send(&app, run, event.clone()).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT status='success' AND await_resolved_at IS NULL FROM public.process_runs WHERE id=$1"
    ).bind(run).fetch_one(&pool).await?);
    sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1")
        .bind(child)
        .execute(&pool)
        .await?;
    for _ in 0..2 {
        let (http, response) = send(&app, run, event.clone()).await;
        assert_eq!(http, StatusCode::OK);
        assert_eq!(response["duplicate"], true);
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.await_resolved_at IS NOT NULL AND c.status='SUCCESS' AND NOT c.paused
           AND NOT p.paused AND p.data->>'collab_rounds'='1'
           AND (SELECT count(*) FROM public.process_run_events WHERE run_id=r.id)=2
         FROM public.process_runs r JOIN public.work c ON c.id=r.await_work_id
         JOIN public.work p ON p.id=c.parent_id WHERE r.id=$1"
        )
        .bind(run)
        .fetch_one(&pool)
        .await?
    );
    Ok(())
}

pub(in crate::app::process) async fn seed_permit(
    pool: &PgPool,
    run: Uuid,
    before: &str,
    original: &str,
) -> Uuid {
    let permit = Uuid::new_v4();
    sqlx::query(
        "WITH launched AS (
             UPDATE public.process_runs
             SET launch_snapshot=launch_snapshot || jsonb_build_object('authorization_permit',$2::uuid)
             WHERE id=$1 RETURNING launcher_agent_id
         )
         INSERT INTO public.service_action_authorizations(
             id,operation_key,agent_id,approver_user_id,source,capability_kind,capability_name,
             runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,
             policy_version,preview,claimed_at,dispatch_expected,dispatch_claimed_at,
             encrypted_arguments,encrypted_receipt,finished_at)
         SELECT $2,$2::uuid::text,a.id,a.user_id,'mcp','tool','process_start',
             'internal','synthetic',repeat('1',64),repeat('2',64),'software','ask',$3,
             1,'Synthetic launch',now(),true,now(),
             CASE WHEN $3<>'completed' THEN $4 END,
             CASE WHEN $3='completed' THEN $4 END,
             CASE WHEN $3<>'executing' THEN now() END
         FROM launched JOIN public.agents a ON a.id=launched.launcher_agent_id",
    )
    .bind(run)
    .bind(permit)
    .bind(before)
    .bind(original)
    .execute(pool)
    .await
    .unwrap();
    permit
}
