use super::*;
#[cfg(galaris_server)]
use {
    crate::app::process::sharing_router::tests::{token, user},
    crate::core::{crypto::Encryption, params},
    serde_json::Value,
    sqlx::PgPool,
    std::{sync::Arc, time::Duration},
    tokio_util::sync::CancellationToken,
    uuid::Uuid,
};

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_run_export_checks_scope_and_masks_credentials() {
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
    let account = user(&pool, &format!("export-{}", Uuid::new_v4()), false).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let run = Uuid::new_v4();
    let url = format!(
        "http://{}/api/processes/runs/{run}/export",
        listener.local_addr().unwrap()
    );
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: shutdown.clone(),
    };
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::process::routes().with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let bearer = token(&account, &key);
    let get = |query: &str| {
        client
            .get(format!("{url}{query}"))
            .bearer_auth(&bearer)
            .send()
    };
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(get("").await.unwrap().status(), StatusCode::FORBIDDEN);
    let owner = user(&pool, &format!("launcher-{run}"), false).await;
    sqlx::query(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
         agent AS (
            INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
            SELECT $1,$2,id,'Synthetic','Export' FROM title RETURNING id
         ), config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id
         ), service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($1,'Synthetic','','{}') RETURNING id
         ), definition AS (
            INSERT INTO public.process_definitions(service_id,engine_process_id,label,share_id,share_kind)
            SELECT service.id,$1,'Synthetic',config.id,'process' FROM service,config RETURNING id
         ), run AS (
            INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
                correlation_id,callback_token,launch_snapshot,raw_snapshot)
            SELECT $3,definition.id,agent.id,'fixture',$1,'hidden-callback',$4,$5
            FROM definition,agent RETURNING id
         )
         INSERT INTO public.process_run_events(run_id,source,event_type,payload)
         SELECT run.id,'fixture','synthetic',jsonb_build_object('index',i,' API-Key ','hidden-key')
         FROM run,generate_series(1,12) i"
    ).bind(format!("export-{run}")).bind(owner.0).bind(run)
        .bind(json!({"files":[{"download_url":"hidden-url"}],"future":"keep"}))
        .bind(json!({"token":"hidden-token","receipt":"safe"})).execute(&pool).await.unwrap();
    for code in ["PROCESS_ADMIN", "AGENT_MANAGE_ALL"] {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
                     SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(account.1)
        .bind(code)
        .execute(&pool)
        .await
        .unwrap();
        if code == "PROCESS_ADMIN" {
            assert_eq!(get("").await.unwrap().status(), StatusCode::NOT_FOUND);
        }
    }
    assert_eq!(
        get("?page_size=501").await.unwrap().status(),
        StatusCode::OK
    );
    for invalid in ["?page_size=0", "?after_event=-1"] {
        assert_eq!(
            get(invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let first: Value = get("?page_size=10")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!first.to_string().contains("hidden-"));
    assert!(first["run"].get("callback_token").is_none());
    assert_eq!(first["run"]["service_code"], "fixture");
    assert_eq!(
        first["raw_snapshot"],
        json!({"token":"***","receipt":"safe"})
    );
    assert_eq!(first["launch_snapshot"]["files"][0]["download_url"], "***");
    assert_eq!(first["launch_snapshot"]["future"], "keep");
    assert_eq!(first["events"].as_array().unwrap().len(), 10);
    assert_eq!(first["next_event"], first["events"][9]["id"]);
    let second: Value = get(&format!("?after_event={}", first["next_event"]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["events"].as_array().unwrap().len(), 2);
    assert_eq!(second["events"][0]["payload"]["index"], 11);
    assert_eq!(second["next_event"], Value::Null);
    let stored: String = sqlx::query_scalar(
        "SELECT raw_snapshot->>'token' FROM public.process_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, "hidden-token");
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[test]
fn diagnostic_export_redacts_at_any_depth_without_cutting_utf8() {
    let detail = "é".repeat(65_537);
    let source = (0..20).fold(
        json!({"authorization":"hidden","message":detail}),
        |value, _| json!([value]),
    );
    let clean = sanitize(source, false).unwrap();
    let row = clean.pointer(&"/0".repeat(20)).unwrap();
    assert_eq!(row["message"], detail);
    assert_eq!(row["authorization"], "***");
}
