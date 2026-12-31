use super::*;
#[test]
fn mixed_protocols_publish_only_supported_capabilities() {
    let mut target = Target {
        code: "fixture".into(),
        label: "Example".into(),
        protocol: "samba".into(),
        messenger: true,
        indexing: "recursive".into(),
    };
    let value = target.description(false).unwrap();
    assert_eq!(value["recommended_listing_limit"], 500);
    assert_eq!(value["file_indexing_mode"], "recursive");
    assert_eq!(value["capabilities"], json!(MUTABLE));
    target.protocol.clear();
    let journal = target.description(false).unwrap();
    assert_eq!(journal["file_indexing_mode"], "excluded");
    assert_eq!(journal["root_listable"], false);
    assert_eq!(journal["capabilities"], json!(MESSENGER));
    target.messenger = false;
    assert!(target.description(false).is_none());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_discovery_separates_service_configuration_from_scoped_browser_access() {
    use crate::app::file_share::test_support::{agent, user};
    use crate::app::inference::transport::provider_transport;
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, reader) = user(&pool, &["FILE_ACCESS"]).await;
    let (_, admin) = user(&pool, &["SERVICE_ACCESS", "AGENT_MANAGE_ALL"]).await;
    let (_, outside) = user(&pool, &["FILE_ACCESS"]).await;
    let agent = agent(&pool, owner).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/file-share", listener.local_addr().unwrap());
    let app = crate::app::file_share::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let schemes = format!("{base}/browser/schemes?agent_id={agent}");
    let bridges = format!("{base}/bridges");
    let get = |url: &str, token: &str| client.get(url).bearer_auth(token).send();
    assert_eq!(
        get(&bridges, &reader).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&schemes, &outside).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&schemes, &admin).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let rows: Vec<Value> =
        serde_json::from_slice(&get(&schemes, &reader).await.unwrap().bytes().await.unwrap())
            .unwrap();
    assert!(rows.iter().any(|r| r["scheme"] == "file"));
    assert!(
        !rows
            .iter()
            .any(|r| r["scheme"] == "document" || r["scheme"] == "memory")
    );
    let protocols: Vec<Value> =
        serde_json::from_slice(&get(&bridges, &admin).await.unwrap().bytes().await.unwrap())
            .unwrap();
    let samba = protocols.iter().find(|r| r["service"] == "samba").unwrap();
    assert_eq!(samba["params"][1]["type"], "password");
    assert_eq!(samba["params"][2]["required"], false);
    let url = format!("{base}/browser/entry?agent_id={agent}&uri=storage%3A%2F%2Fexample.txt");
    assert_eq!(
        client
            .patch(&url)
            .bearer_auth(&reader)
            .header("content-type", "application/json")
            .body(r#"{"name":"new.txt"}"#)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .delete(&url)
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    // Keep the assignment live so only the grant changes when the
    // exact same actor reopens the browser.
    sqlx::query(
        "DELETE FROM public.role_privileges p USING public.assignments a
         WHERE p.role_id=a.role_id AND a.user_id=$1",
    )
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        get(&schemes, &reader).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    task.abort();
}
