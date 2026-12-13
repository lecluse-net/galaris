use super::*;

#[tokio::test]
async fn editor_bootstrap_requires_the_configured_origin_and_protects_the_ticket() {
    let origin = Origin::new("https://example.invalid:8443/", false);
    let id = Uuid::new_v4();
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "example.invalid:8443".parse().unwrap());
    let first = page(Extension(origin.clone()), Path(id), headers.clone()).await.unwrap();
    let second = page(Extension(origin.clone()), Path(id), headers.clone()).await.unwrap();
    assert_eq!(first.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(first.headers()[header::CACHE_CONTROL], "no-store");
    assert_ne!(first.headers()[header::CONTENT_SECURITY_POLICY], second.headers()[header::CONTENT_SECURITY_POLICY]);
    headers.insert(header::ORIGIN, "https://foreign.invalid".parse().unwrap());
    assert_eq!(origin.check(&headers).unwrap_err().status(), StatusCode::FORBIDDEN);
    headers.remove(header::ORIGIN);
    headers.insert(header::HOST, "example.invalid:8444".parse().unwrap());
    assert!(origin.check(&headers).is_err());
    assert!(Origin::new("http://example.invalid", false).0.is_none());
    assert!(Origin::new("http://localhost:8484", true).0.is_some());
    assert!(Origin::new("https://example.invalid/path", false).0.is_none());
    let response = cookie_response(id, "synthetic", "https://example.invalid", json!({}));
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains(&format!("Path=/api/code/gateway/{id}/;")));
    for flag in ["HttpOnly", "Secure", "SameSite=strict"] {
        assert!(cookie.contains(flag));
    }
}

#[test]
fn editor_requests_stay_inside_the_repository() {
    for input in [
        json!({"file":"../elsewhere"}),
        json!({"file":"src/../elsewhere"}),
        json!({"file":"/etc/test"}),
        json!({"view":"terminal"}),
        json!({"mode":"owner"}),
    ] {
        let request: controls::Request = serde_json::from_value(input).unwrap();
        assert_eq!(request.validate().unwrap_err().status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let request: controls::Request = serde_json::from_value(json!({"file":"src/lib.rs"})).unwrap();
    request.validate().unwrap();
    assert_eq!(request.navigation(), json!({"file":"src/lib.rs","view":"changes"}));
}
