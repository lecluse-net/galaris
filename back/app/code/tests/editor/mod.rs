use super::*;

pub(in crate::app::code) async fn exercise_ticket(
    pool: &sqlx::PgPool,
    session: Uuid,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let ticket = digest("synthetic-ticket");
    sqlx::query(
        "UPDATE code_sessions SET state='ready',ticket_digest=$2,
                 ticket_expires_at=now()+interval '60 seconds' WHERE id=$1",
    )
    .bind(session)
    .bind(&ticket)
    .execute(&mut *tx)
    .await?;
    let admitted = Lease::lock(&mut tx, session, false).await.unwrap();
    assert_eq!(admitted.ticket_digest.as_deref(), Some(ticket.as_str()));
    // Simulate time passing while the admitted SSH discovery holds the lock.
    sqlx::query("UPDATE code_sessions SET ticket_expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(session)
        .execute(&mut *tx)
        .await?;
    let late = Lease::lock(&mut tx, session, false).await.unwrap();
    assert!(late.ticket_digest.is_none());
    assert!(
        sessions::launch(&mut tx, session, "unrelated", "new")
            .await
            .is_err()
    );
    sessions::launch(&mut tx, session, &ticket, "new")
        .await
        .unwrap();
    assert!(
        sessions::launch(&mut tx, session, &ticket, "duplicate")
            .await
            .is_err()
    );
    let cookie: String = sqlx::query_scalar("SELECT cookie_digest FROM code_sessions WHERE id=$1")
        .bind(session)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(cookie, digest("new"));
    tx.rollback().await
}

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
    let standard = Origin::new("HTTPS://ExAmPlE.invalid:443/", false);
    headers.insert(header::HOST, "Example.invalid:443".parse().unwrap());
    headers.insert(
        header::ORIGIN,
        "https://EXAMPLE.INVALID:443".parse().unwrap(),
    );
    assert_eq!(standard.check(&headers).unwrap(), "https://example.invalid");
    headers.append(header::ORIGIN, "https://elsewhere.invalid".parse().unwrap());
    assert!(standard.check(&headers).is_err());
    for bad in [
        "https://name@example.invalid",
        "https://example.invalid#part",
        "https://example.invalid?query",
        "https://example.invalid/path/..",
    ] {
        assert!(Origin::new(bad, false).0.is_none());
    }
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
    for file in ["", "src/\u{85}file.rs", "src/\u{7f}file.rs"] {
        let request: controls::Request = serde_json::from_value(json!({"file":file})).unwrap();
        request.validate().unwrap();
    }
    assert!(super::super::presentation::valid_file(&"é".repeat(1024)));
    assert!(!super::super::presentation::valid_file(&"é".repeat(1025)));
    assert!(!super::super::presentation::valid_file("src/abc\0def"));
    let path = "src/".repeat(260) + "lib.rs";
    let request: controls::Request = serde_json::from_value(json!({"file":path})).unwrap();
    request.validate().unwrap();
    assert_eq!(request.navigation()["file"], path);
}
