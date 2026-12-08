use std::{sync::Arc, time::Duration};

use axum::http::{HeaderValue, header};
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::Client;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::core::params::{self, crypto::Encryption};

use super::*;

mod control;
mod realtime;
use crate::app::process::scheduled_admission::PROFILE;

#[test]
fn summaries_use_the_requested_language() {
    let mut headers = HeaderMap::new();
    assert_eq!(summary("waiting", &headers), "The process is waiting for an external or human event.");
    headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fr-FR"));
    assert_eq!(summary("queued", &headers), "Le processus est en file d’attente.");
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_run_detail_applies_live_scope_and_never_exposes_execution_secrets() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4();
    let owner = user(&pool, format!("process-owner-{marker}"), Some("PROCESS_READ")).await;
    let reader = user(&pool, format!("process-reader-{marker}"), Some("PROCESS_READ")).await;
    let admin = user(&pool, format!("process-admin-{marker}"), Some("PROCESS_ADMIN")).await;
    let denied = user(&pool, format!("process-denied-{marker}"), None).await;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id",
    )
    .bind(format!("process-agent-{marker}"))
    .bind(owner.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let work_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work (id,label,ai,cost,agent_id) VALUES($1,'Synthetic',false,0,$2)")
        .bind(work_id)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let (_, external) = seed_run(&pool, agent, work_id, false).await;
    let (native_share, native) = seed_run(&pool, agent, work_id, true).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/processes", listener.local_addr().unwrap());
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::process::routes().with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let read = |prefix: &str, run, principal: &User| {
        client
            .get(format!("{base}/{prefix}/{run}"))
            .bearer_auth(principal.token(&key))
            .header(header::ACCEPT_LANGUAGE, "fr-FR")
            .send()
    };
    let get = |run, principal: &User| read("runs", run, principal);

    assert_eq!(get(external, &denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(get(external, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(get(external, &admin).await.unwrap().status(), StatusCode::NOT_FOUND);
    let detail = get(external, &owner).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(detail["fresh"], false);
    assert_eq!(detail["service_code"], "fixture");
    assert_eq!(detail["summary"], "Le processus est en cours.");
    assert_eq!(detail["work_ids"], json!([work_id]));
    assert_eq!(detail["events"][0]["event_type"], "run.inputs.provenance");
    for private in ["callback_token", "launch_snapshot", "raw_snapshot", "execution_state"] {
        assert!(detail.get(private).is_none());
    }

    assert_eq!(get(native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(read("internal/runs", native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(get(native, &admin).await.unwrap().status(), StatusCode::OK);
    let grant_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(grant_id)
        .bind(native_share)
        .bind(reader.id)
        .execute(&pool)
        .await
        .unwrap();
    let detail = get(native, &reader).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(detail["service_code"], "galaris");
    assert_eq!(detail["output"], json!({"answer":42}));
    assert_eq!(detail["fresh"], true);
    assert_eq!(detail["events"], json!([]));
    let inspected = read("internal/runs", native, &reader).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(inspected["output"], detail["output"]);
    assert_eq!(inspected["label"], detail["process_label"]);
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(read("internal/runs", native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);

    shutdown.cancel();
    server.await.unwrap().unwrap();
}

struct User {
    id: i32,
    email: String,
    role: i32,
}

impl User {
    fn token(&self, key: &str) -> String {
        encode(
            &Header::default(),
            &json!({"sub":self.email, "user_id":self.id, "role_id":self.role,
                     "exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()),
        )
        .unwrap()
    }
}

async fn user(pool: &PgPool, name: String, privilege: Option<&str>) -> User {
    let email = format!("{name}@example.invalid");
    let (id, role): (i32, i32) = sqlx::query_as(
        "WITH usr AS (
             INSERT INTO public.users (email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id
         ), test_role AS (
             INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), assignment AS (
             INSERT INTO public.assignments (user_id,role_id,is_default)
             SELECT usr.id,test_role.id,true FROM usr CROSS JOIN test_role
         ), role_privilege AS (
             INSERT INTO public.role_privileges (role_id,privilege_id)
             SELECT test_role.id,p.id FROM test_role JOIN public.privileges p ON p.code=$3
         )
         SELECT usr.id,test_role.id FROM usr CROSS JOIN test_role",
    )
    .bind(&email)
    .bind(name)
    .bind(privilege)
    .fetch_one(pool)
    .await
    .unwrap();
    User { id, email, role }
}

async fn seed_run(pool: &PgPool, agent: i32, work: Uuid, native: bool) -> (Uuid, Uuid) {
    let (share, run) = (Uuid::new_v4(), Uuid::new_v4());
    let code = format!("process-fixture-{run}");
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic','','{}') RETURNING id",
    )
    .bind(&code)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH sharing AS (
             INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
         ), definition AS (
             INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
             SELECT $3,$4,$5,'Fixture',CASE WHEN $6 THEN $5 END,id,'process' FROM sharing RETURNING id
         ), run AS (
             INSERT INTO public.process_runs(id,process_id,launcher_agent_id,work_id,engine_code,correlation_id,
                                             callback_token,status,output,engine_metadata,raw_snapshot,launch_snapshot)
             SELECT $2,id,$3,$7,CASE WHEN $6 THEN 'galaris' ELSE 'fixture' END,$5,
                    'synthetic-callback-token',CASE WHEN $6 THEN 'success' ELSE 'running' END,
                    '{\"answer\":42}',
                    jsonb_build_object('last_refresh_error','Synthetic timeout',
                                       'native',jsonb_build_object('execution_profile',$8::text)),
                    '{\"opaque\":true}',
                    jsonb_build_object('calendar_dispatch_runtime','rust','process_label','Fixture')
             FROM definition RETURNING id
         )
         INSERT INTO public.process_run_events(run_id,source,event_type,payload)
         SELECT id,'fixture','run.inputs.provenance','{}' FROM run",
    )
    .bind(share)
    .bind(run)
    .bind(agent)
    .bind(service)
    .bind(code)
    .bind(native)
    .bind(work)
    .bind(PROFILE)
    .execute(pool)
    .await
    .unwrap();
    (share, run)
}
