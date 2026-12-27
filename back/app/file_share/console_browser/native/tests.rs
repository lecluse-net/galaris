use super::*;
use crate::app::file_share::{
    console_browser,
    test_support::{agent, user},
};
use tokio_util::sync::CancellationToken;

#[test]
fn rejects_aliases_and_cross_domain_paths_before_looking_up_an_item() {
    for uri in [
        "memory://../agent/2",
        "memory://1",
        "galaris://agent/0",
        "galaris://agent/1/avatar/",
        "galaris://work/../../topic/",
        "galaris://documentation/",
    ] {
        assert!(parse(uri).is_err(), "{uri}");
    }
    assert!(parse("galaris://agent/12/avatar").unwrap().avatar);
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_browser_native_permissions_and_memory_owner_are_rechecked() {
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
    let (owner, token) = user(&pool, &["MEMORY_ACCESS", "AGENT_ACCESS"]).await;
    let (other, other_token) = user(&pool, &["MEMORY_ACCESS"]).await;
    let (_, file_token) = user(&pool, &["FILE_ACCESS", "AGENT_MANAGE_ALL"]).await;
    let first = agent(&pool, owner).await;
    let second = agent(&pool, other).await;
    let own = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    for (id, account) in [(own, first), (foreign, second)] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content,content_hash,size_bytes,media_type)
            VALUES($1,$2,$3,'Synthetic memory','private','123',7,'text/plain')")
            .bind(id).bind(account).bind(id.to_string()).execute(&pool).await.unwrap();
    }
    let app = console_browser::read_routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/file-share/browser",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = |op: &str, uri: &str, auth: &str| {
        http.get(format!("{base}/{op}"))
            .query(&[
                ("agent_id", first.to_string()),
                ("uri", uri.to_owned()),
                ("management", "true".to_owned()),
            ])
            .bearer_auth(auth)
    };
    let path = format!("memory://{own}");
    for (uri, auth, expected) in [
        (path.clone(), &file_token, StatusCode::FORBIDDEN),
        (path.clone(), &other_token, StatusCode::NOT_FOUND),
        (format!("memory://{foreign}"), &token, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            request("content", &uri, auth)
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    let root: Value = request("entries", "galaris://", &token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(root["entries"].as_array().unwrap().len(), 1);
    assert_eq!(root["entries"][0]["uri"], "galaris://agent/");
    for cursor in [0, usize::MAX] {
        let agents: Value = request("entries", "galaris://agent/", &token)
            .query(&[("limit", usize::MAX), ("cursor", cursor)])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(agents["entries"].as_array().unwrap().is_empty(), cursor != 0);
        assert!(agents["next_cursor"].is_null());
    }
    let listing: Value = request("entries", "memory://", &token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listing["entries"].as_array().unwrap().len(), 1);
    assert_eq!(listing["entries"][0]["uri"], path);
    let found: Value = request("search", "memory://", &token)
        .query(&[("query", "synthetic")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(found["hits"][0]["resource"]["uri"], path);
    let response = request("content", &path, &token)
        .header(header::RANGE, "bytes=0-2")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.text().await.unwrap(), "pri");
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(own)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request("info", &path, &token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
}
