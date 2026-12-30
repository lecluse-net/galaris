use super::*;
use crate::app::file_share::{
    console_browser,
    test_support::{agent, user},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_document_browser_rechecks_domain_and_agent_rights() {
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
    let (owner, token) = user(&pool, &["DOCUMENT_ACCESS", "DATASET_READ"]).await;
    let (_, text_token) = user(&pool, &["DOCUMENT_ACCESS", "AGENT_MANAGE_ALL"]).await;
    let first = agent(&pool, owner).await;
    let other = agent(&pool, owner).await;
    let report = Uuid::new_v4();
    let dataset = Uuid::new_v4();
    for (id, kind, media, body) in [
        (report, "text", "text/html", "hello"),
        (dataset, "data", "application/json", "{}"),
    ] {
        sqlx::query("WITH config AS (INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id)
            INSERT INTO public.documents(id,title,provider_code,resource_id,content_hash,share_id,share_kind,
            owner_agent_id,content,size_bytes,document_format,media_type)
            SELECT $1,'Synthetic '||$2,'native',$3,encode(sha256(convert_to($4,'UTF8')),'hex'),config.id,'document',
            $5,$4,octet_length($4),$2,$6 FROM config")
            .bind(id).bind(kind).bind(id.to_string()).bind(body).bind(first).bind(media).execute(&pool).await.unwrap();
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
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = |op: &str, uri: &str, agent: i32, bearer: &str| {
        client
            .get(format!("{base}/{op}"))
            .query(&[("agent_id", agent.to_string()), ("uri", uri.to_owned())])
            .bearer_auth(bearer)
    };
    let doc = format!("document://{report}");
    let data = format!("data://{dataset}");
    for (auth, expect_data, limit) in [
        (&token, true, 500),
        (&text_token, false, 500),
        (&token, true, usize::MAX),
        (&text_token, false, i64::MAX as usize),
    ] {
        let result: Value = request("entries", "document://", first, auth)
            .query(&[("limit", limit)])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let rows = result["entries"].as_array().unwrap();
        assert!(rows.iter().any(|entry| entry["uri"] == doc));
        assert_eq!(rows.iter().any(|entry| entry["uri"] == data), expect_data);
    }
    let result: Value = request("search", "data://", first, &token)
        .query(&[("query", "Synthetic data")])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        result["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["resource"]["uri"] == data)
    );
    // The Document attachment metadata path is internal. Browser requests
    // cannot select its authority even when browsing in management mode.
    for management in [false, true] {
        assert_eq!(
            request("info", &data, first, &text_token)
                .query(&[("management", management)])
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        request("content", &doc, other, &token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let response = request("content", &doc, first, &token)
        .header("Range", "bytes=1-3")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.text().await.unwrap(), "ell");
    sqlx::query("UPDATE public.documents SET deleted_at=now() WHERE id=$1")
        .bind(report)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request("content", &doc, first, &token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    server.abort();
}
