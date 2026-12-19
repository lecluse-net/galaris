use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    http: &Client,
    origin: &str,
    service: i32,
    owner: i32,
    other: i32,
    owner_jwt: &str,
    other_jwt: &str,
    api_token: &str,
    key: &Encryption,
    reference: &str,
) {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,user_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(owner)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'password',$2)")
        .bind(id).bind(key.encrypt("synthetic secret")).execute(pool).await.unwrap();
    let base = format!("{origin}/api/connections/{id}");
    let url = format!("{base}/mail");
    let share = format!("{base}/sharing?kind=mail_message&locator={reference}");
    let grant = |version, grants: Value| {
        http.put(&share)
            .bearer_auth(owner_jwt)
            .json(&json!({"level":"private","grants":grants,"expected_lock_version":version}))
            .send()
    };
    let get = |token: &str| {
        http.get(&url)
            .query(&[("message_ref", reference)])
            .bearer_auth(token)
            .send()
    };
    assert_eq!(get(other_jwt).await.unwrap().status(), 404);
    let (port, peer, observed, resume) = imap::fixture::serve_mail(true, false).await;
    save_protocol(pool, service, protocol(port, "tls")).await;
    let search = tokio::spawn(
        http.get(format!(
            "{url}?mailbox=INBOX&subject=Test&since=2025-02-01&unread=true&limit=1"
        ))
        .bearer_auth(owner_jwt)
        .send(),
    );
    timeout(Duration::from_secs(5), observed)
        .await
        .unwrap()
        .unwrap();
    resume.send(()).unwrap();
    let page: Value = search
        .await
        .unwrap()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["messages"][0]["ref"], reference);
    peer.await.unwrap();
    let recipient = json!([{"kind":"user","id":other,"can_write":false}]);
    grant(1, recipient.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let (port, peer) = imap::fixture::serve_browser().await;
    save_protocol(pool, service, protocol(port, "tls")).await;
    let item: Value = get(other_jwt)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    peer.await.unwrap();
    let path = item["attachments"][0]["uri"].as_str().unwrap();
    let download = || {
        http.get(format!("{origin}{path}"))
            .bearer_auth(other_jwt)
            .send()
    };
    let (port, peer) = imap::fixture::serve_browser().await;
    save_protocol(pool, service, protocol(port, "tls")).await;
    let file = download().await.unwrap().error_for_status().unwrap();
    assert_eq!(file.headers()["cache-control"], "private, no-store");
    assert_eq!(file.bytes().await.unwrap().as_ref(), b"hi");
    peer.await.unwrap();
    assert_eq!(
        http.patch(&url)
            .bearer_auth(other_jwt)
            .json(&json!({"message_ref":reference,"seen":true}))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    grant(2, json!([]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(download().await.unwrap().status(), 404);
    let (port, peer, observed, resume) = imap::fixture::serve_mail(true, false).await;
    save_protocol(pool, service, protocol(port, "tls")).await;
    let folder = format!("{base}/sharing?kind=mail_folder&locator=INBOX");
    let access = |version, grants: Value| {
        http.put(&folder)
            .bearer_auth(owner_jwt)
            .json(&json!({"level":"private","grants":grants,"expected_lock_version":version}))
            .send()
    };
    access(1, recipient)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let late = tokio::spawn(
        http.get(format!(
            "{url}?mailbox=INBOX&subject=Test&since=2025-02-01&unread=true&limit=1"
        ))
        .bearer_auth(other_jwt)
        .send(),
    );
    timeout(Duration::from_secs(5), observed)
        .await
        .unwrap()
        .unwrap();
    access(2, json!([]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    resume.send(()).unwrap();
    assert_eq!(late.await.unwrap().unwrap().status(), 404);
    peer.await.unwrap();
    let mut payload = json!({"to":["owner@example.test"],"bcc":["blind@example.test"],"subject":"Test","body":"Personal text",
        "attachments":[{"filename":"sample.txt","content_base64":"aGk="}],"idempotency_key":"test-key"});
    let send = |token: &str, body: &Value| {
        http.post(format!("{url}/send"))
            .bearer_auth(token)
            .json(body)
            .send()
    };
    for lost in [false, true] {
        let (port, archive, copy) = imap::fixture::serve_archive().await;
        let (smtp, worker, received) = imap::fixture::serve_delivery(lost).await;
        let mut config = protocol(port, "tls");
        config["settings"]["smtp_port"] = json!(smtp.to_string());
        config["settings"]["smtp_security"] = json!("starttls");
        save_protocol(pool, service, config).await;
        assert_eq!(send(other_jwt, &payload).await.unwrap().status(), 404);
        assert_eq!(send(api_token, &payload).await.unwrap().status(), 403);
        payload["idempotency_key"] = json!(format!("test-key-{lost}"));
        let receipt: Value = send(owner_jwt, &payload)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let data = received.await.unwrap();
        worker.await.unwrap();
        let raw = std::str::from_utf8(&data).unwrap();
        assert!(!raw.contains("blind@example.test"));
        assert!(raw.contains("sample.txt"));
        assert!(raw.contains("UGVyc29uYWwgdGV4dA=="));
        if lost {
            assert_eq!(receipt["status"], "uncertain");
            archive.abort();
        } else {
            assert_eq!(receipt["status"], "sent");
            assert_eq!(receipt["accepted_recipients"], 1);
            assert_eq!(receipt["rejected_recipients"], 1);
            assert_eq!(receipt["archived"], true);
            assert_eq!(copy.await.unwrap(), data);
            archive.await.unwrap();
        }
        let again: Value = send(owner_jwt, &payload)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(again, receipt);
        let mut edited = payload.clone();
        edited["body"] = json!("changed");
        assert_eq!(send(owner_jwt, &edited).await.unwrap().status(), 409);
    }
    sqlx::query("DELETE FROM share_configs WHERE id IN (SELECT share_id FROM connection_resource_shares WHERE connection_id=$1)")
        .bind(id).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}
