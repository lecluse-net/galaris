use super::super::postgres::{user, value};
use super::*;
use crate::{app::file_share::managed, core::storage};
use serde_json::json;
use sqlx::PgPool;
use std::fs;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and a disposable managed file root"]
async fn postgres_dataset_attachment_keeps_agent_scope_and_immutable_alias() {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
    let (writer, token) = user(&pool, &["DATASET_EDIT"]).await;
    let (other, outsider) = user(&pool, &["DATASET_EDIT"]).await;
    let (_, reader) = user(&pool, &["DATASET_READ"]).await;
    let mut agents = Vec::new();
    for manager in [writer, writer, other] {
        let agent: i32 = sqlx::query_scalar(
            "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
             INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
             SELECT $1,id,'attach-' || gen_random_uuid(),'Synthetic','Source' FROM title RETURNING id",
        ).bind(manager).fetch_one(&pool).await.unwrap();
        agents.push(agent);
    }
    let root = storage::configured_file_root().expect("disposable managed store root");
    fs::create_dir_all(&root).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await.unwrap();
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let marker = root.join(".store-uuid");
    if !marker.try_exists().unwrap() {
        fs::write(&marker, store.to_string()).unwrap();
    }
    assert_eq!(
        fs::read_to_string(marker).unwrap().trim(),
        store.to_string()
    );
    let file = Uuid::new_v4();
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: file,
            agent_id: agents[0],
            name: "proof.txt",
            media_type: "text/plain",
            content: b"test".to_vec(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/datasets", listener.local_addr().unwrap());
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let create = |body: Value| {
        client
            .post(&base)
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let parent = value(
        create(json!({"title":"Synthetic target"}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let source = value(
        create(json!({"title":"Agent source","owner_agent_id":agents[0]}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let id = Uuid::parse_str(parent["id"].as_str().unwrap()).unwrap();
    let path = format!("{base}/{id}/attachments");
    let attach = |auth: &str, agent: i32, reference: &str| {
        client
            .post(&path)
            .bearer_auth(auth)
            .header("content-type", "application/json")
            .body(json!({"agent_id":agent,"uri":reference,"name":"Other label"}).to_string())
    };
    for (auth, agent, reference, status) in [
        (&reader, agents[0], uri.as_str(), StatusCode::FORBIDDEN),
        (&outsider, agents[2], uri.as_str(), StatusCode::NOT_FOUND),
        (&token, agents[2], uri.as_str(), StatusCode::FORBIDDEN),
        (&token, agents[1], uri.as_str(), StatusCode::NOT_FOUND),
        (
            &token,
            agents[0],
            "document://folders/",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        value(attach(auth, agent, reference).send().await.unwrap(), status).await;
    }
    let added = value(
        attach(&token, agents[0], &uri).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(added["uri"], uri);
    assert_eq!(added["name"], "proof.txt");
    let alias = format!("data://{id}/attachments/{}", added["id"].as_str().unwrap());
    let saved: Uuid = sqlx::query_scalar("SELECT file_id FROM public.file_aliases WHERE uri=$1")
        .bind(alias)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, file);
    let data = source["uri"].as_str().unwrap();
    value(
        attach(&token, agents[1], data).send().await.unwrap(),
        StatusCode::NOT_FOUND,
    )
    .await;
    let reference = value(
        attach(&token, agents[0], data).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(reference["uri"], data);
    assert_eq!(reference["name"], "Other label");
    let bytes = root.join(storage::file_key(file));
    fs::write(&bytes, b"oops").unwrap();
    value(
        attach(&token, agents[0], &uri).send().await.unwrap(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let items = value(
        client.get(&path).bearer_auth(&token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["uri"] == uri && a["size_bytes"] == 4)
    );
    let current = value(
        client
            .get(format!("{base}/{id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(current["revision"], parent["revision"]);
    assert_eq!(current["lock_version"], parent["lock_version"]);
    server.abort();
    fs::remove_file(bytes).unwrap();
}
