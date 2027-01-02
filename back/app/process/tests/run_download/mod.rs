use crate::app::process::journey_ports;
use axum::http::header;
use std::{fs, time::Duration};

use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;

struct TempStore(PathBuf);
impl Drop for TempStore {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_process_run_download_binds_token_expiry_file_and_launcher_access() {
    crate::subscribe_process_events();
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
    let run = Uuid::new_v4();
    let root = storage::configured_file_root()
        .unwrap()
        .join(format!("process-download-{run}"));
    fs::create_dir(&root).unwrap();
    let store = TempStore(root);
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await.unwrap();
    let identity: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&pool)
        .await
        .unwrap();
    fs::write(store.0.join(".store-uuid"), identity.to_string()).unwrap();

    let mut tx = pool.begin().await.unwrap();
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users(email,hashed_password,is_active)
            VALUES($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Process' FROM owner,title RETURNING id",
    )
    .bind(format!("download-{run}@example.invalid"))
    .bind(format!("download-{run}"))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let file = Uuid::new_v4();
    let uri = journey_ports::managed::create(
        &mut tx,
        &store.0,
        journey_ports::managed::Create {
            id: file,
            agent_id: agent,
            name: "source.txt",
            media_type: "text/plain",
            content: b"synthetic attachment".to_vec(),
        },
    )
    .await
    .unwrap();
    let token = Uuid::new_v4().simple().to_string();
    let slot = Uuid::new_v4().simple().to_string();
    let before = Utc::now() - chrono::Duration::minutes(5);
    let after = Utc::now() + chrono::Duration::minutes(5);
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id
         ), service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($1,'Synthetic','','{}') RETURNING id
         ), definition AS (
            INSERT INTO public.process_definitions(service_id,engine_process_id,label,share_id,share_kind)
            SELECT service.id,$1,'Synthetic',config.id,'process' FROM service,config RETURNING id
         )
         INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
            correlation_id,callback_token,launch_snapshot)
         SELECT $2,id,$3,'fixture',$1,$4,$5 FROM definition"
    ).bind(format!("download-{run}")).bind(run).bind(agent).bind(&token)
      .bind(json!({"files":[
        {"id":slot,"uri":uri,"filename":"report.txt","content_type":"text/plain","expires_at":after},
        {"id":"expired","path":uri,"filename":"report.txt","content_type":"text/plain","expires_at":before}
      ]})).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/processes/runs",
        listener.local_addr().unwrap()
    );
    let app = with_root(Some(store.0.clone())).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let get = |id: Uuid, key: &str| client.get(format!("{base}/{id}/files/{key}"));
    let auth = "X-Galaris-Callback-Token";
    assert_eq!(
        get(Uuid::new_v4(), &slot)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for denied in [
        get(run, &slot),
        get(run, &slot).bearer_auth(&token).header(auth, "wrong"),
        get(run, &file.to_string()).bearer_auth(&token),
        get(run, "expired").bearer_auth(&token),
    ] {
        assert_eq!(denied.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let response = get(run, &slot).header(auth, &token).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"report.txt\""
    );
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        b"synthetic attachment"
    );
    let range = get(run, &slot)
        .bearer_auth(&token)
        .header(header::RANGE, "bytes=0-8")
        .send()
        .await
        .unwrap();
    assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(range.bytes().await.unwrap().as_ref(), b"synthetic");
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(file)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get(run, &slot)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
}
