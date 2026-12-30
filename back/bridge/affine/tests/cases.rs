#[test]
fn concurrent_accounts_keep_their_own_session_while_the_idle_cache_is_full() {
    let active = (0u16..=128)
        .map(|index| {
            let mut identity = [127u8; 32];
            identity[..2].copy_from_slice(&index.to_be_bytes());
            (identity, session(identity).unwrap())
        })
        .collect::<Vec<_>>();
    for (identity, held) in &active {
        assert!(Arc::ptr_eq(held, &session(*identity).unwrap()));
    }
    assert!(!Arc::ptr_eq(&active[0].1, &active[128].1));
}

#[test]
fn blob_session_respects_cookie_scope_expiry_and_retained_size() {
    let encryption = Encryption::from_master_key(
        Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="), false,
    )
    .unwrap();
    let login = Url::parse("https://files.example.invalid/api/auth/sign-in").unwrap();
    let root = Url::parse("https://files.example.invalid/api/workspaces").unwrap();
    let mut headers = HeaderMap::new();
    for rejected in [
        "expired=value; Path=/; Max-Age=0",
        "foreign=value; Domain=other.example.invalid; Path=/",
        "narrow=value; Path=/api/auth",
        "prefix=value; Path=/api/work",
        "default=value",
    ] {
        headers.append(header::SET_COOKIE, HeaderValue::from_static(rejected));
    }
    let mut cookies = Cookies::default();
    cookies.update(&headers, &login);
    assert!(cookies.header(&root).is_none());
    headers.append(header::SET_COOKIE, HeaderValue::from_static("session=fixture; Path=/api; Secure"));
    cookies.update(&headers, &login);
    let grant = Grant::issued(&cookies, &encryption).unwrap();
    let (active, issued) = grant.request(&encryption, &root).unwrap();
    let header = active.header(&root).unwrap();
    assert_eq!(header, "session=fixture");
    assert!(header.is_sensitive());
    assert!(!issued.contains("session=fixture"));
    let replacement = Grant::issued(&cookies, &encryption).unwrap();
    // A late unauthorized response belongs only to its own session generation.
    assert!(Arc::ptr_eq(
        &issued,
        &grant.request(&encryption, &root).unwrap().1
    ));
    assert!(!Arc::ptr_eq(
        &issued,
        &replacement.request(&encryption, &root).unwrap().1
    ));
    headers.append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "extra+id={}; Domain=.example.invalid; Path=/",
            "x".repeat(16_384)
        ))
        .unwrap(),
    );
    cookies.update(&headers, &login);
    let oversized = Grant::issued(&cookies, &encryption).unwrap();
    let (active, encrypted) = oversized.request(&encryption, &root).unwrap();
    assert!(encrypted.len() > 16_384);
    let header = active.header(&root).unwrap();
    assert!(header.is_sensitive());
    assert_eq!(
        header,
        format!("session=fixture; extra+id={}", "x".repeat(16_384)).as_str()
    );
    let mut plain = Cookies::default();
    plain.update(
        &headers,
        &Url::parse("http://files.example.invalid/api/auth/sign-in").unwrap(),
    );
    assert!(
        !plain
            .header(&root)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("session=")
    );
    assert!(Grant::limited(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new()).is_none());
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("1200"));
    let limited = Grant::limited(StatusCode::TOO_MANY_REQUESTS, &headers).unwrap();
    assert!(limited.until > Instant::now() + std::time::Duration::from_secs(600));
    assert!(limited.request(&encryption, &root).is_none());
}

#[tokio::test]
async fn redirects_stay_within_the_account_and_preserve_range_cookie_and_key() {
    use axum::{
        Router,
        http::{Method, Uri},
        response::IntoResponse,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    crate::core::tls::install_default();
    let encryption =
        Encryption::from_master_key(Some("synthetic affine test encryption key"), false).unwrap();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let login = count.clone();
    let peer = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
        let login = login.clone();
        async move {
            if uri.path() == "/proxy/api/auth/sign-in" {
                assert_eq!(method, Method::POST);
                assert_eq!(uri.query(), Some("tenant=synthetic"));
                login.fetch_add(1, Ordering::SeqCst);
                return (
                    StatusCode::TEMPORARY_REDIRECT,
                    [("location", "/proxy/sign-in")],
                )
                    .into_response();
            }
            if uri.path() == "/proxy/sign-in" {
                assert_eq!(method, Method::POST);
                return (
                    StatusCode::OK,
                    [("set-cookie", "id+token=synthetic; Path=/proxy")],
                )
                    .into_response();
            }
            assert_eq!(headers["cookie"], "id+token=synthetic");
            assert_eq!(method, Method::GET);
            if uri.path().ends_with("/cycle") {
                return (StatusCode::FOUND, [("location", "/proxy/cycle")]).into_response();
            }
            if uri.path().ends_with("/exit") {
                return (StatusCode::FOUND, [("location", "/other/route")]).into_response();
            }
            assert_eq!(headers["range"], "bytes=4-6");
            let hop: usize = uri
                .path()
                .strip_prefix("/proxy/hop/")
                .map(|s| s.parse().unwrap())
                .unwrap_or_default();
            if hop < 12 {
                return (
                    StatusCode::FOUND,
                    [("location", format!("/proxy/hop/{}", hop + 1))],
                )
                    .into_response();
            }
            (StatusCode::PARTIAL_CONTENT, "abc").into_response()
        }
    });
    let task = tokio::spawn(async move { axum::serve(server, peer).await.unwrap() });
    let blobs = Blobs::new(
        &format!("{origin}/proxy?tenant=synthetic#ignored"),
        "fixture@example.test".into(),
        "fixture".into(),
        [41; 32],
        &encryption,
    )
    .unwrap();
    let key = format!("space/{}?#", "a".repeat(4097));
    let target = blobs.blob_url(&key).unwrap();
    assert!(target.path().ends_with("%3F%23"));
    assert_eq!(target.query(), Some("tenant=synthetic"));
    assert_eq!(blobs.blob_url(target.as_str()).unwrap(), target);
    assert!(
        blobs
            .blob_url("https://foreign.example.invalid/api/workspaces/space/blobs/key")
            .is_none()
    );
    assert!(
        blobs
            .blob_url(&format!("{origin}/proxy/api/auth/sign-in"))
            .is_none()
    );
    assert!(blobs.blob_url("space/%2E%2E").is_none());
    let bytes = blobs
        .open_range("space/key", Some((4, 3)))
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes, "abc");
    assert!(blobs.open("space/cycle").await.is_none());
    assert!(blobs.open("space/exit").await.is_none());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    task.abort();
}
