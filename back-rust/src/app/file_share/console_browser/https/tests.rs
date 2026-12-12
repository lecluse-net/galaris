use super::*;
use tokio::io::AsyncReadExt;

#[test]
fn signed_query_stays_opaque_and_original_descriptor_excludes_provider_etag() {
    let resource = Resource::parse(
        "https://Assets.EXAMPLE/cafe%CC%81.mp4?s=a%2Fb%3D&n=5+6",
        None,
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("video/mp4; codecs=test"),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_static("1700000000"),
    );
    headers.insert(header::ETAG, HeaderValue::from_static("\"origin\""));
    let item = resource.descriptor(&headers);
    assert_eq!(
        item["uri"],
        "https://assets.example/caf%C3%A9.mp4?s=a%2Fb%3D&n=5+6"
    );
    assert_eq!(item["name"], "café.mp4");
    assert_eq!(item["entry_name"], item["name"]);
    assert_eq!(item["size"], 1_700_000_000);
    assert_eq!(item["media_type"], "video/mp4");
    assert_eq!(item["capabilities"], json!(["copy", "info", "read"]));
    assert_eq!(item["indexing_status"], "excluded");
    assert_eq!(item["etag"], Value::Null);
    let next = Resource::parse("../movie", Some(&resource.url)).unwrap();
    assert_eq!(next.url.as_str(), "https://assets.example/movie");
}

#[tokio::test]
async fn every_location_requires_public_https_without_credentials() {
    let origin = Url::parse("https://assets.example/path/").unwrap();
    for target in [
        "http://example.org/a",
        "https://@example.org/",
        "//account:secret@example.org/",
        "/a#secret",
        "/a?q=%0A",
        "/a%00b",
        "https://example.org:0/",
    ] {
        assert!(Resource::parse(target, Some(&origin)).is_err());
    }
    for target in [
        "//127.0.0.1/a",
        "https://[::1]/a",
        "https://10.2.3.4/a",
        "https://[::ffff:127.0.0.1]/a",
        "https://169.254.169.254/a",
    ] {
        let resource = Resource::parse(target, Some(&origin)).unwrap();
        let err = resource.request(Method::HEAD, None).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}

fn remote(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Remote {
    let mut reply = axum::http::Response::builder().status(status);
    for &(key, value) in headers {
        reply = reply.header(key, value);
    }
    reply.body(body.to_vec()).unwrap().into()
}

#[tokio::test]
async fn snapshot_checks_declared_and_observed_length_and_rewinds_the_file() {
    for src in [
        remote(200, &[("content-length", "6")], b""),
        remote(200, &[], b"abcdef"),
    ] {
        assert_eq!(
            snapshot(src, 5).await.unwrap_err().status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
    assert!(
        snapshot(remote(200, &[("content-length", "4")], b"ab"), 5)
            .await
            .is_err()
    );
    let src = remote(
        200,
        &[("content-type", "Text/HTML; charset=utf-8")],
        b"abcde",
    );
    let (mut file, size, media) = snapshot(src, 5).await.unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, b"abcde");
    assert_eq!(size, 5);
    assert_eq!(media, "text/html");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn video_validates_content_range_and_bounds_providers_ignoring_range() {
    use crate::app::file_share::media::Span;
    let mut request = HeaderMap::new();
    request.insert(header::RANGE, HeaderValue::from_static("bytes=2-4"));
    let span = Span::select(&request, 8, None).unwrap();
    for src in [
        remote(206, &[("content-range", "bytes 2-4/8")], b"cde"),
        remote(200, &[], b"abcdefgh"),
    ] {
        let body = video::selected(src, span, 8).await.unwrap();
        assert_eq!(axum::body::to_bytes(body, 3).await.unwrap(), &b"cde"[..]);
    }
    for src in [
        remote(206, &[], b"cde"),
        remote(206, &[("content-range", "bytes 1-4/8")], b"bcde"),
        remote(206, &[("content-range", "bytes 2-3/8")], b"cd"),
        remote(206, &[("content-range", "bytes 2-4/10")], b"cde"),
        remote(200, &[], b"ab"),
    ] {
        assert!(video::selected(src, span, 8).await.is_err());
    }
    let body = video::selected(remote(200, &[], b"abc"), span, 8)
        .await
        .unwrap();
    assert!(axum::body::to_bytes(body, 3).await.is_err());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_https_browser_checks_role_and_agent_before_public_egress() {
    use crate::app::{
        file_share::{
            console_browser::read_routes,
            test_support::{agent, user},
        },
        llm::rig::provider_transport,
    };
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
    let (owner, token) = user(&pool, &["FILE_ACCESS"]).await;
    let (_, outsider) = user(&pool, &["FILE_EDIT"]).await;
    let (_, denied) = user(&pool, &[]).await;
    let agent_id = agent(&pool, owner).await;
    let router = read_routes().with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for path in ["info", "content", "entries", "search"] {
        let url = format!(
            "http://{address}/api/file-share/browser/{path}?agent_id={agent_id}&management=true&uri=https%3A%2F%2F127.0.0.1%2Fprivate&query=test"
        );
        for (bearer, expected) in [(&denied, 403), (&outsider, 404), (&token, 422)] {
            let reply = client.get(&url).bearer_auth(bearer).send().await.unwrap();
            assert_eq!(reply.status().as_u16(), expected, "{path}");
        }
    }
    server.abort();
}
