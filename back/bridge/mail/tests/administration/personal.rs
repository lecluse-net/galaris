use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    http: &Client,
    origin: &str,
    service: i32,
    agent: i32,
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
    let catalogue = |jwt: &str| {
        http.get(format!("{origin}/api/mail/accounts"))
            .bearer_auth(jwt)
            .send()
    };
    let prefs = format!("{url}/preferences");
    let settings = json!({"revision":0,"settings":{"signature":"Private signature"}});
    assert_eq!(http.put(&prefs).bearer_auth(other_jwt).json(&settings).send().await.unwrap().status(),404);
    for expected in [200,409] {
        assert_eq!(http.put(&prefs).bearer_auth(owner_jwt).json(&settings).send().await.unwrap().status(),expected);
    }
    let stored: Value = http.get(&prefs).bearer_auth(owner_jwt).send().await.unwrap().json().await.unwrap();
    assert_eq!(stored["settings"],settings["settings"]);
    let task = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost)
         VALUES($1,'Prepare an answer',$2,$3,false,0)",
    )
    .bind(task)
    .bind(agent)
    .bind(owner)
    .execute(pool)
    .await
    .unwrap();
    let activity = format!("{url}/activity");
    for _ in 0..2 {
        let response = http.post(&activity).bearer_auth(owner_jwt)
            .json(&json!({"message_ref":reference,"work_id":task}))
            .send().await.unwrap();
        assert_eq!(response.status(), 204);
    }
    let linked = || http.get(&activity).bearer_auth(owner_jwt)
        .query(&[("message_ref",reference)]).send();
    let entries: Vec<Value> = linked().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], json!(task));
    let target = format!(
        "m1_{}",
        URL_SAFE_NO_PAD.encode(br#"{"mailbox":"INBOX","uid_validity":701,"uid":42}"#)
    );
    for (from, to) in [(reference, target.as_str()), (target.as_str(), reference)] {
        let mut tx = pool.begin().await.unwrap();
        crate::bridge::mail::personal::workspace::follow_move(&mut tx, id, from, to)
            .await.unwrap();
        tx.commit().await.unwrap();
        let refs: Vec<String> = sqlx::query_scalar(
            "SELECT message_ref FROM mail_activity_links WHERE work_id=$1",
        ).bind(task).fetch_all(pool).await.unwrap();
        assert_eq!(refs, [to]);
    }
    sqlx::query("UPDATE public.work SET deleted_at=now() WHERE id=$1")
        .bind(task).execute(pool).await.unwrap();
    let hidden: Vec<Value> = linked().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(hidden.is_empty());
    sqlx::query("DELETE FROM public.work WHERE id=$1")
        .bind(task)
        .execute(pool)
        .await
        .unwrap();
    let avatar_key = Uuid::new_v4();
    sqlx::query("UPDATE users SET avatar_key=$1,avatar_mime_type='image/png',avatar=$2 WHERE id=$3")
        .bind(avatar_key)
        .bind(b"synthetic avatar".as_slice())
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
    let accounts: Value = catalogue(owner_jwt)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let accounts = accounts.as_array().unwrap();
    let personal = accounts.iter().find(|a| a["id"] == id).unwrap();
    assert_eq!(personal["shared"], false);
    assert_eq!(personal["email"], "fixture@example.test");
    assert_eq!(personal["user_id"], owner);
    assert_eq!(personal["avatar_url"], format!("/api/auth/avatars/{avatar_key}"));
    assert_eq!(personal["has_avatar"], true);
    let managed = accounts
        .iter()
        .find(|a| a["agent_id"].is_number() && a["shared"] == false)
        .unwrap();
    assert!(managed["user_id"].is_null());
    assert!(managed["avatar_url"].is_null());
    assert_eq!(managed["has_avatar"], false);
    assert_eq!(managed["email"], "fixture@example.test");
    assert_eq!(
        catalogue(other_jwt)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!([])
    );
    let agent_url = format!("{origin}/api/connections/{}/mail", managed["id"]);
    let draft_id = Uuid::new_v4();
    let agent_draft = format!("{agent_url}/drafts/{draft_id}");
    let content = json!({"to":"owner@example.test","subject":"Private subject","body":"Private body","attachments":[]});
    let save = |jwt: &str, revision: i32| {
        http.put(&agent_draft)
            .bearer_auth(jwt)
            .json(&json!({"revision":revision,"content":content}))
            .send()
    };
    assert_eq!(save(other_jwt, 0).await.unwrap().status(), 404);
    assert_eq!(save(api_token, 0).await.unwrap().status(), 403);
    assert_eq!(save(owner_jwt, 0).await.unwrap().status(), 200);
    assert_eq!(save(owner_jwt, 1).await.unwrap().status(), 200);
    assert_eq!(save(owner_jwt, 1).await.unwrap().status(), 409);
    let list: Value = http
        .get(format!("{agent_url}/drafts"))
        .bearer_auth(owner_jwt)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list[0]["preview"]["subject"], "Private subject");
    let stored: String = sqlx::query_scalar("SELECT preview||payload FROM mail_drafts WHERE id=$1")
        .bind(draft_id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!stored.contains("Private"));
    assert_eq!(
        http.get(&agent_draft)
            .bearer_auth(owner_jwt)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["content"],
        content
    );
    for (revision, expected) in [(1, 409), (2, 204)] {
        assert_eq!(
            http.delete(format!("{agent_draft}?revision={revision}"))
                .bearer_auth(owner_jwt)
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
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
    let (port, peer) = imap::fixture::serve_pages().await;
    save_protocol(pool, service, protocol(port, "tls")).await;
    for pass in 0..4 {
        let started = std::time::Instant::now();
        let page: Value = http.get(format!("{url}?mailbox=INBOX&limit=50&cached=true&refresh={}",pass >= 2))
            .bearer_auth(owner_jwt).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        eprintln!("synthetic IMAP pass {pass}: {:?}", started.elapsed());
        assert_eq!(page["messages"].as_array().unwrap().len(), 50);
        assert_eq!(page["messages"][0]["subject"], if pass == 3 { "Test 702/50" } else { "Test 701/50" });
        assert_eq!(page["messages"][0]["seen"], pass == 2);
        assert_eq!(page["messages"][49]["seen"], pass == 2);
        if pass == 1 {
            let filtered: Value = http.get(format!("{url}?mailbox=INBOX&cached=true&flagged=true"))
                .bearer_auth(owner_jwt).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
            assert_eq!(filtered["messages"], json!([]));
        }
    }
    let monitored = format!("{url}?mailbox=INBOX&cached=true&monitor=true");
    assert_eq!(http.get(&monitored).bearer_auth(api_token).send().await.unwrap().status(),403);
    sqlx::query("UPDATE mail_cache_entries SET updated_at=now()-interval '2 hours' WHERE connection_id=$1")
        .bind(id).execute(pool).await.unwrap();
    let stale: Value = http.get(&monitored).bearer_auth(owner_jwt).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    assert_eq!(stale["refresh"], true);
    assert_eq!(stale["messages"][0]["subject"], "Test 702/50");
    let state = AppState { pool: pool.clone(), encryption: Some(Arc::new(key.clone())),
        secure_cookies:false, shutdown: CancellationToken::new() };
    let due = |hours: i32| sqlx::query("UPDATE mail_sync_targets SET next_check=now(),
        last_viewed=now()-interval '1 hour' * $2::integer WHERE connection_id=$1")
        .bind(id).bind(hours).execute(pool);
    let next = crate::bridge::mail::personal::sync::next;
    assert!(!next(&state).await.unwrap());
    for (hours, seconds) in [(1,900), (30,3600), (80,21600)] {
        due(hours).await.unwrap();
        assert!(next(&state).await.unwrap());
        let remaining: i32 = sqlx::query_scalar("SELECT extract(epoch FROM next_check-now())::int
            FROM mail_sync_targets WHERE connection_id=$1").bind(id).fetch_one(pool).await.unwrap();
        assert!((seconds-15..=seconds).contains(&remaining));
    }
    peer.await.unwrap();
    let payload: String = sqlx::query_scalar("SELECT payload FROM mail_cache_entries WHERE connection_id=$1 AND kind='page' AND payload IS NOT NULL")
        .bind(id).fetch_one(pool).await.unwrap();
    assert!(!payload.contains("sender@example.test"));
    let cached = format!("{url}?mailbox=INBOX&limit=50&cached=true");
    assert_eq!(http.get(&cached).bearer_auth(other_jwt).send().await.unwrap().status(),404);
    sqlx::query("UPDATE connections SET active=false WHERE id=$1").bind(id).execute(pool).await.unwrap();
    assert_eq!(http.get(&cached).bearer_auth(owner_jwt).send().await.unwrap().status(),404);
    due(1).await.unwrap();
    assert!(next(&state).await.unwrap());
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM mail_sync_targets WHERE connection_id=$1")
        .bind(id).fetch_one(pool).await.unwrap(), 0);
    sqlx::query("UPDATE connections SET active=true WHERE id=$1").bind(id).execute(pool).await.unwrap();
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
    let agent = i32::try_from(managed["agent_id"].as_i64().unwrap()).unwrap();
    let managed_id = i32::try_from(managed["id"].as_i64().unwrap()).unwrap();
    let reply_scope = async |ambiguous| {
        use crate::app::services::native_capabilities::mail::{Change, Read};
        let mut tx = pool.begin().await.unwrap();
        let (send, read) = Read::Change(Change::Reply)
            .admit_with_origin(&mut tx, agent)
            .await
            .unwrap();
        let sender = send.account(managed_id).unwrap();
        let selector = json!({"service_code":sender.code,"account_email":"fixture@example.test"});
        assert_eq!(send.select(&selector).unwrap().id, managed_id);
        let origin = read.unwrap();
        if ambiguous {
            assert!(origin.select(&selector).is_err());
        } else {
            assert_eq!(origin.select(&selector).unwrap().id, managed_id);
        }
        tx.rollback().await.unwrap();
    };
    let recipient = json!([{"kind":"user","id":other,"can_write":false}]);
    let mut recipients = recipient.clone();
    recipients.as_array_mut().unwrap().push(json!({"kind":"agent","id":agent,"can_write":false}));
    grant(1, recipients)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let accounts: Vec<Value> = catalogue(other_jwt)
        .await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(accounts.is_empty(), "A shared message must not expose its owner's mailbox");
    let shared: Vec<Value> = http.get(format!("{origin}/api/connections/shared?kind=mail_message"))
        .bearer_auth(other_jwt).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(shared.iter().any(|grant| grant["connection_id"] == id && grant["locator"] == reference));
    // The delegate and sender have the same provider and email alias.
    // Sharing the message makes only the original's selector ambiguous.
    reply_scope(true).await;
    let (port, peer) = imap::fixture::serve_header().await;
    save_protocol(pool, service, protocol(port, "tls")).await;
    let summary: Value = http
        .get(&url)
        .query(&[("message_ref", reference), ("header_only", "true")])
        .bearer_auth(other_jwt)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(summary["ref"], reference);
    assert!(summary.get("body").is_none());
    peer.await.unwrap();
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
    reply_scope(false).await;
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
        "html_body":"<p><strong>Personal text</strong></p>",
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
        let draft = Uuid::new_v4();
        let draft_url = format!("{url}/drafts/{draft}");
        http.put(&draft_url)
            .bearer_auth(owner_jwt)
            .json(&json!({"revision":0,"content":content}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let revision = if lost { 1 } else { 2 };
        payload["draft"] = json!([draft, revision]);
        payload["idempotency_key"] = json!(format!("draft-{draft}-{revision}"));
        if revision == 2 {
            // Refusing a nonexistent revision must leave its key available
            // when the next edit creates exactly that revision.
            assert_eq!(send(owner_jwt, &payload).await.unwrap().status(), 409);
            http.put(&draft_url)
                .bearer_auth(owner_jwt)
                .json(&json!({"revision":1,"content":content}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        }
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
        assert!(raw.contains("multipart/alternative"));
        assert!(raw.contains("Content-Type: text/html"));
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
        assert_eq!(
            http.get(&draft_url)
                .bearer_auth(owner_jwt)
                .send()
                .await
                .unwrap()
                .status(),
            if lost { 200 } else { 404 }
        );
        let mut edited = payload.clone();
        edited["body"] = json!("changed");
        assert_eq!(send(owner_jwt, &edited).await.unwrap().status(), 409);
    }
    // Cancellation wins before a claim. A claimed revision cannot be cancelled
    // or submitted twice, even if a second worker sees the same due row.
    use crate::{app::signals, core::websocket::{self, Wakeup}};
    let shutdown = state.shutdown.clone();
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(), state.clone(), "https://example.invalid",
        &crate::app::realtime::POLICIES,
        vec![signals::wakeup(), Wakeup::Notice("test.ready", ready.clone())],
    );
    timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
    let mut changes = signals::MAIL_SCHEDULE.clock(Duration::from_secs(60));
    changes.tick().await;
    let (port, archive, copy) = imap::fixture::serve_archive().await;
    let (smtp, worker, received) = imap::fixture::serve_delivery(false).await;
    let mut config = protocol(port, "tls");
    config["settings"]["smtp_port"] = json!(smtp.to_string());
    config["settings"]["smtp_security"] = json!("starttls");
    save_protocol(pool,service,config).await;
    let timed = Uuid::new_v4();
    let timed_url = format!("{url}/drafts/{timed}");
    http.put(&timed_url).bearer_auth(owner_jwt).json(&json!({"revision":0,"content":content}))
        .send().await.unwrap().error_for_status().unwrap();
    let mut timed_input = payload.clone();
    for rev in [1,2] {
        timed_input["draft"] = json!([timed,rev]);
        timed_input["idempotency_key"] = json!(format!("draft-{timed}-{rev}"));
        // An elapsed deadline remains a scheduled draft until the worker
        // acquires it. Cancellation still wins before that claim.
        timed_input["send_at"] = json!(if rev == 1 {
            Utc::now() - chrono::Duration::seconds(1)
        } else {
            Utc::now() + chrono::Duration::hours(1)
        });
        let queued: Value = send(owner_jwt,&timed_input).await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(queued["status"],"scheduled");
        timeout(Duration::from_secs(2), changes.tick()).await.unwrap();
        assert_eq!(send(owner_jwt,&timed_input).await.unwrap().status(),409);
        if rev==1 {
            http.patch(format!("{timed_url}?revision=1")).bearer_auth(owner_jwt).send().await.unwrap().error_for_status().unwrap();
            timeout(Duration::from_secs(2), changes.tick()).await.unwrap();
        }
    }
    // On startup an existing future delivery must wake at its deadline without a new notice.
    let stored: String = sqlx::query_scalar("UPDATE mail_drafts SET send_at=now()+interval '500 milliseconds' WHERE id=$1 RETURNING scheduled_envelope")
        .bind(timed).fetch_one(pool).await.unwrap();
    assert!(!stored.contains("blind@example.test"));
    let scheduler = tokio::spawn(crate::bridge::mail::serve_scheduled(state, shutdown.clone()));
    let delivered = timeout(Duration::from_secs(4), received).await.unwrap().unwrap();
    shutdown.cancel();
    scheduler.await.unwrap();
    crate::bridge::mail::personal::submission::scheduled::dispatch(pool,key,timed).await.unwrap();
    assert_eq!(copy.await.unwrap(),delivered);
    worker.await.unwrap();
    archive.await.unwrap();
    assert_eq!(http.patch(format!("{timed_url}?revision=2")).bearer_auth(owner_jwt).send().await.unwrap().status(),409);
    // Both peers close after the first attempt. Replaying a reply without
    // a draft must need neither the original IMAP message nor another DATA.
    let (port, peer) = imap::fixture::serve_browser().await;
    let (smtp, worker, received) = imap::fixture::serve_delivery(true).await;
    let mut config = protocol(port, "tls");
    config["settings"]["smtp_port"] = json!(smtp.to_string());
    config["settings"]["smtp_security"] = json!("starttls");
    save_protocol(pool, service, config).await;
    let reply = json!({"to":["owner@example.test"],"bcc":["blind@example.test"],"subject":"Re: Test",
        "body":"Reply","reply_to_ref":reference,"idempotency_key":"synthetic-reply"});
    let receipt: Value = send(owner_jwt, &reply)
        .await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(receipt["status"], "uncertain");
    let mime = received.await.unwrap();
    assert!(std::str::from_utf8(&mime).unwrap().contains("In-Reply-To: <test-23@example.test>"));
    worker.await.unwrap();
    peer.await.unwrap();
    let replay: Value = send(owner_jwt, &reply)
        .await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(replay, receipt);
    let folder_grant = http.put(format!("{base}/sharing?kind=mail_folder&locator=Notes%2FTodo"))
        .bearer_auth(owner_jwt)
        .json(&json!({"level":"private","grants":[{"kind":"user","id":other,"can_write":true}],"expected_lock_version":1}))
        .send().await.unwrap();
    assert!(folder_grant.status().is_success());
    let edit = |jwt: &str, body: Value| http.post(format!("{url}/folders")).bearer_auth(jwt).json(&body).send();
    let rename = json!({"action":"rename","source":"Notes","name":"Été & Co","parent":"INBOX"});
    assert_eq!(edit(other_jwt, rename.clone()).await.unwrap().status(), 404);
    assert_eq!(edit(api_token, rename.clone()).await.unwrap().status(), 403);
    for accepted in [false, true] {
        let (port, peer) = imap::fixture::serve_folder(b"A3 RENAME \"Notes\" \"INBOX/&AMk-t&AOk- &- Co\"", accepted).await;
        let mut config = protocol(port, "tls");
        config["param_map"].as_object_mut().unwrap().remove("allowed_mailboxes");
        save_protocol(pool, service, config).await;
        let result = edit(owner_jwt, rename.clone()).await.unwrap();
        assert_eq!(result.status().is_success(), accepted);
        peer.await.unwrap();
        let path: String = sqlx::query_scalar("SELECT r.locator FROM connection_resource_shares r
            JOIN share_effective_access e USING(share_id) WHERE connection_id=$1 AND resource_kind='mail_folder'
            AND e.user_id=$2 AND e.can_write").bind(id).bind(other).fetch_one(pool).await.unwrap();
        assert_eq!(path, if accepted { "INBOX/&AMk-t&AOk- &- Co/Todo" } else { "Notes/Todo" });
    }
    let empty = json!({"action":"empty","source":"Spam","role":"junk"});
    assert_eq!(edit(other_jwt, empty.clone()).await.unwrap().status(), 404);
    assert_eq!(edit(api_token, empty.clone()).await.unwrap().status(), 403);
    let mail_ref = |uid| format!("m1_{}", URL_SAFE_NO_PAD.encode(
        json!({"mailbox":"Spam","uid_validity":701,"uid":uid}).to_string()
    ));
    for (kind, locator) in [("mail_folder", "Spam".to_owned()), ("mail_message", mail_ref(23)), ("mail_message", mail_ref(24))] {
        http.put(format!("{base}/sharing")).query(&[("kind",kind),("locator",&locator)])
            .bearer_auth(owner_jwt)
            .json(&json!({"level":"private","grants":[{"kind":"user","id":other,"can_write":true}],"expected_lock_version":1}))
            .send().await.unwrap().error_for_status().unwrap();
    }
    for accepted in [false, true] {
        let (port, peer) = imap::fixture::serve_empty(accepted).await;
        let mut config = protocol(port, "tls");
        config["param_map"].as_object_mut().unwrap().remove("allowed_mailboxes");
        save_protocol(pool, service, config).await;
        let mut request = empty.clone();
        if !accepted { request["source"] = json!("Notes"); }
        let response = edit(owner_jwt, request).await.unwrap();
        assert_eq!(response.status(), if accepted { 200 } else { 422 });
        peer.await.unwrap();
        let paths: Vec<String> = sqlx::query_scalar("SELECT r.locator FROM connection_resource_shares r
            JOIN share_effective_access e USING(share_id) WHERE connection_id=$1 AND e.user_id=$2 AND e.can_write")
            .bind(id).bind(other).fetch_all(pool).await.unwrap();
        assert!(paths.iter().any(|path| path == "Spam"));
        assert_eq!(paths.contains(&mail_ref(23)), !accepted);
        assert!(paths.contains(&mail_ref(24)));
    }
    sqlx::query("DELETE FROM share_configs WHERE id IN (SELECT share_id FROM connection_resource_shares WHERE connection_id=$1)")
        .bind(id).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}
