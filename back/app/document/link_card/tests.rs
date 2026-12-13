use super::super::agent_library::tests::{agent, document, user};
use super::*;
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn public_metadata_uses_first_values_and_never_promotes_page_markup() {
    let url = "https://example.invalid/path/page?q=a&n=b";
    let info = metadata::page(
        link_url(url).unwrap(),
        "text/html",
        br#"
        <title>Fallback</title><meta name="twitter:title" content="Alternative">
        <meta property="og:title" content=" A &lt;video&gt; ">
        <meta property="og:title" content="Ignored">
        <meta name="description" content=" A   &amp; B ">
        <meta property="og:image:secure_url" content="http://example.invalid/image">
        <meta property="og:image" content="../image.png">
        <iframe src="https://example.invalid"></iframe>"#,
    );
    assert_eq!(
        info.image.as_ref().unwrap().as_str(),
        "https://example.invalid/image.png"
    );
    let html = info.fragment(url).unwrap();
    assert!(
        html.contains("A &lt;video&gt;") && html.contains("A &amp; B"),
        "{html}"
    );
    assert!(
        html.contains("galaris-web-card") && !html.contains("<img") && !html.contains("iframe"),
        "{html}"
    );
    assert!(!html.contains("Ignored") && !html.contains("Alternative"));
    for input in [
        "http://example.invalid",
        "https://user:pass@example.invalid",
        "https://127.0.0.1/test",
        "javascript:run()",
    ] {
        assert!(link_url(input).is_err());
    }
}

static FETCHES: AtomicUsize = AtomicUsize::new(0);

fn fixture(url: Url, limit: usize, truncate: bool) -> BoxFuture<'static, Content> {
    Box::pin(async move {
        FETCHES.fetch_add(1, Ordering::SeqCst);
        match url.host_str().unwrap() {
            "www.youtube.com" => {
                assert_eq!(url.path(), "/oembed");
                assert_eq!(limit, 128 * 1024);
                Ok((url,"application/json".into(),serde_json::to_vec(&json!({"title":"Synthetic <video>","author_name":"Example","thumbnail_url":"https://images.example.invalid/preview.png"})).unwrap()))
            }
            "images.example.invalid" => {
                assert_eq!(limit, 5 * 1024 * 1024);
                let mut bytes = std::io::Cursor::new(Vec::new());
                image::DynamicImage::new_rgba8(20, 10)
                    .write_to(&mut bytes, image::ImageFormat::Png)
                    .unwrap();
                Ok((url, "image/png".into(), bytes.into_inner()))
            }
            "example.invalid" => {
                assert!(truncate);
                Ok((url, "application/pdf".into(), b"Synthetic".to_vec()))
            }
            _ => panic!("Unexpected preview destination"),
        }
    })
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable thumbnail root"]
async fn postgres_document_link_cards_authorize_before_fetch_and_before_cache_disclosure()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    assert!(
        std::env::var_os("GALARIS_THUMBNAIL_ROOT")
            .is_some_and(|path| std::path::Path::new(&path).is_absolute())
    );
    let mut tx = pool.begin().await?;
    let (owner, token) = user(&mut tx, EDIT).await;
    let (reader, other) = user(&mut tx, EDIT).await;
    let (viewer, read_only) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (_, denied) = user(&mut tx, &["FILE_ACCESS"]).await;
    let managed = agent(&mut tx, owner, "Synthetic preview", false).await;
    let (id, share) = document(&mut tx, Some(owner), None, "text", &[]).await;
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(reader).execute(&mut *tx).await?;
    tx.commit().await?;
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let app = routes_with(Transport(fixture)).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/documents", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let url = format!("https://youtu.be/abcd1234_-A?fixture={id}");
    let card = |who: &str| {
        client
            .post(format!("{base}/{id}/link-card"))
            .bearer_auth(who)
            .json(&json!({"url":url}))
            .send()
    };
    let image = |who: &str, query: &str, value: &str| {
        client
            .post(format!("{base}/link-card/thumbnail{query}"))
            .bearer_auth(who)
            .json(&json!({"url":value}))
            .send()
    };
    assert_eq!(card(&other).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(card(&read_only).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        image(&token, "", "http://example.invalid").await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(FETCHES.load(Ordering::SeqCst), 0);
    let response: Value = card(&token).await?.error_for_status()?.json().await?;
    assert!(response["attachment"].is_null());
    let html = response["html"].as_str().unwrap();
    assert!(html.contains("Synthetic &lt;video&gt;") && !html.contains("attachments/"));
    let cached = image(&token, &format!("?agent_id={managed}"), &url)
        .await?
        .error_for_status()?;
    assert_eq!(cached.headers()["cache-control"], "no-store");
    assert_eq!(cached.headers()["content-type"], "image/webp");
    let bytes = cached.bytes().await?;
    assert_eq!(image::guess_format(&bytes)?, image::ImageFormat::WebP);
    assert_eq!(image(&read_only, "", &url).await?.bytes().await?, bytes);
    sqlx::query(
        "DELETE FROM role_privileges p USING assignments a
                 WHERE a.user_id=$1 AND a.role_id=p.role_id",
    )
    .bind(viewer)
    .execute(&pool)
    .await?;
    assert_eq!(
        image(&read_only, "", &url).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        image(&denied, "", &url).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        image(&other, &format!("?agent_id={managed}"), &url)
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(FETCHES.load(Ordering::SeqCst), 2);
    assert_eq!(
        image(&token, "", "https://example.invalid/no-image.pdf")
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    let unchanged:bool=sqlx::query_scalar("SELECT revision=1 AND NOT EXISTS(SELECT FROM document_attachments WHERE document_id=$1) FROM documents WHERE id=$1")
        .bind(id).fetch_one(&pool).await?;
    assert!(unchanged);
    server.abort();
    Ok(())
}
