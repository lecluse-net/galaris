use std::sync::Arc;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::Client;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::{net::TcpListener, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::core::params;

mod indexed;
mod personal;

#[tokio::test]
#[ignore = "requires a synchronized disposable rust_test PostgreSQL database"]
async fn postgres_web_editor_discovers_mailboxes_for_exact_managed_account_only() {
    crate::core::tls::install_default();
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_max_level(tracing::Level::ERROR)
        .try_init();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let mark = Uuid::new_v4().simple().to_string();
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("mail-editor-{mark}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query("INSERT INTO public.role_privileges (role_id, privilege_id) SELECT $1,id FROM public.privileges WHERE code='CONNECTION_EDIT'")
            .bind(role).execute(&pool).await.unwrap().rows_affected(),
        1,
    );
    let person = |name| format!("{name}-{mark}@example.test");
    let owner_email = person("owner");
    let other_email = person("other");
    let owner = insert_person(&pool, &owner_email, role).await;
    let other = insert_person(&pool, &other_email, role).await;
    let family = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO public.user_refresh_sessions (user_id,family_id,token_hash,expires_at)
         VALUES($1,$2,$3,now()+interval '10 minutes')",
    )
    .bind(owner)
    .bind(&family)
    .bind(hex::encode(Sha256::digest(format!("refresh-{mark}"))))
    .execute(&pool)
    .await
    .unwrap();
    let api_token = format!("ut_synthetic_mail_{mark}");
    sqlx::query(
        "INSERT INTO public.user_tokens (user_id,token_encrypted,token_hash,enabled)
         VALUES($1,$2,$3,true)",
    )
    .bind(owner)
    .bind(encryption.encrypt(&api_token))
    .bind(hex::encode(Sha256::digest(&api_token)))
    .execute(&pool)
    .await
    .unwrap();
    let token = |user, email, family: Option<&str>| {
        encode(
            &Header::default(),
            &json!({"sub":email,"user_id":user,"role_id":role,"session_family":family,
                "exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(signing_key.as_bytes()).expect("valid test signing key"),
        )
        .unwrap()
    };
    let owner_jwt = token(owner, &owner_email, Some(&family));
    let other_jwt = token(other, &other_email, None);

    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles (label,gender) VALUES ($1,'N') RETURNING id")
            .bind(format!("Synthetic Mail {mark}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,code,first_name,last_name)
         VALUES ($1,$2,$3,'Synthetic','Mail') RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("mail-agent-{mark}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    crate::bridge::mail::diagnostic::verify(&pool, &encryption, agent).await;
    // The fixture expects exactly one TLS session, after all denials. Inactive
    // is intentional: editors discover folders before enabling their account.
    let (port, provider) = imap::fixture::serve(Security::StartTls).await;
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,mail_config,connection_schema,global_params)
         VALUES($1,'Synthetic mail editor','',$2,$3,$4) RETURNING id",
    )
    .bind(format!("mail-editor-{mark}"))
    .bind(protocol(port, "starttls"))
    .bind(json!({"params":{
        "email":{"type":"string"}, "password":{"type":"password"},
        "folders":{"type":"string"}
    }}))
    .bind(json!({"email":{"value":"fixture@example.test","forced":true}}))
    .fetch_one(&pool)
    .await
    .unwrap();
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,false) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
         VALUES($1,'email','ignored-local@example.test'),($1,'password',$2),($1,'folders','[\"Configured only\"]')",
    )
    .bind(account)
    .bind(encryption.encrypt("synthetic secret"))
    .execute(&pool)
    .await
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/mail/connections",
        listener.local_addr().unwrap()
    );
    let uri = format!("{endpoint}/{account}/mailboxes");
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    let app = router(Transport::Fixture(imap::fixture::trust()))
        .merge(super::super::journal::routes())
        .merge(super::super::personal::routes())
        .merge(crate::app::connection::routes())
        .merge(crate::app::file_share::routes())
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(encryption.clone()),
            secure_cookies: false,
            shutdown: cancellation.clone(),
        });
    let mut downloads = app.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    assert_eq!(
        http.get(&uri).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        http.get(&uri)
            .bearer_auth(&api_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http.get(&uri)
            .bearer_auth(&other_jwt)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http.get(format!("{endpoint}/0/mailboxes"))
            .bearer_auth(&owner_jwt)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    save_protocol(
        &pool,
        service,
        json!({"settings":{"imap_host":"127.0.0.1"}}),
    )
    .await;
    assert_eq!(
        http.get(&uri)
            .bearer_auth(&owner_jwt)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    save_protocol(&pool, service, protocol(port, "starttls")).await;
    let response = http.get(&uri).bearer_auth(&owner_jwt).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!([
            {"name":"INBOX","delimiter":"/","attributes":["\\HasNoChildren"],"role":"inbox","selectable":true,"label":"INBOX"},
            {"name":"Envoy&AOk-s","delimiter":null,"attributes":["\\Sent"],"role":"sent","selectable":true,"label":"Envoyés"},
            {"name":"Other box/x","delimiter":".","attributes":["\\NoSelect"],"role":null,"selectable":false,"label":"Other box/x"},
        ])
    );
    provider.await.unwrap();

    let probe = format!("{endpoint}/{account}/test");
    assert_eq!(
        http.post(&probe)
            .bearer_auth(&other_jwt)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (port, provider) = imap::fixture::serve(Security::Tls).await;
    let (smtp_port, smtp, _done) = imap::fixture::serve_smtp(true, true).await;
    let mut config = protocol(port, "tls");
    config["settings"]["smtp_port"] = json!(smtp_port.to_string());
    config["settings"]["smtp_security"] = json!("starttls");
    save_protocol(&pool, service, config).await;
    let response = http
        .post(&probe)
        .bearer_auth(&owner_jwt)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // The test honors folder restrictions, unlike the editor's discovery list.
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({
            "connection_id":account, "status":{
                "connection_id":account, "email_address":"fixture@example.test",
                "imap_ok":true,"smtp_ok":true,"mailboxes":0,
                "sent_mailbox":null,"trash_mailbox":null,
            }
        })
    );
    provider.await.unwrap();
    smtp.await.unwrap();

    let message = format!(
        "m1_{}",
        URL_SAFE_NO_PAD.encode(br#"{"mailbox":"INBOX","uid_validity":701,"uid":23}"#)
    );
    let browser = format!(
        "{}/browser/message?message_ref={message}&agent_id={agent}&connection_id={account}&body_limit=5",
        endpoint.trim_end_matches("/connections")
    );
    let browse = |jwt: &str| http.get(&browser).bearer_auth(jwt).send();
    assert_eq!(
        browse(&owner_jwt).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code='MAIL_ACCESS'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        browse(&other_jwt).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        browse(&owner_jwt).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(account)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        browse(&owner_jwt).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query(
        "UPDATE public.connection_params SET param_value='inbox'
                 WHERE connection_id=$1 AND param_name='folders'",
    )
    .bind(account)
    .execute(&pool)
    .await
    .unwrap();
    let (port, provider) = imap::fixture::serve_browser().await;
    save_protocol(&pool, service, protocol(port, "tls")).await;
    let response = browse(&owner_jwt).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let detail = response.json::<Value>().await.unwrap();
    assert_eq!(detail["body"], "hello");
    assert_eq!(detail["next_body_offset"], 5);
    let prefix = format!("mail-editor-{mark}://account/{account}/attachment/{message}/");
    assert!(
        detail["attachments"][0]["uri"]
            .as_str()
            .unwrap()
            .starts_with(&prefix)
    );
    provider.await.unwrap();

    // Follow the opaque attachment URI through File Share, including both
    // privilege checks and the exact account/part selection.
    let attachment = detail["attachments"][0]["uri"].as_str().unwrap();
    let files = |jwt: &str, operation: &str, resource: &str| {
        let mut path = url::Url::parse(&format!(
            "{}/file-share/browser/{operation}",
            endpoint.trim_end_matches("/mail/connections")
        ))
        .unwrap();
        path.query_pairs_mut()
            .append_pair("agent_id", &agent.to_string())
            .append_pair("uri", resource);
        http.get(path).bearer_auth(jwt)
    };
    assert_eq!(
        files(&owner_jwt, "content", attachment)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='FILE_ACCESS'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        files(&other_jwt, "content", attachment)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (port, provider) = imap::fixture::serve(Security::Tls).await;
    save_protocol(&pool, service, protocol(port, "tls")).await;
    let root = format!("mail-editor-{mark}://account/{account}/");
    let page = files(&owner_jwt, "entries", &root).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let page = page.json::<Value>().await.unwrap();
    let entries = page["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["metadata"]["mailbox"], "INBOX");
    assert_eq!(entries[0]["metadata"]["mail_connection_id"], account);
    provider.await.unwrap();
    let (port, provider) = imap::fixture::serve_browser().await;
    save_protocol(&pool, service, protocol(port, "tls")).await;
    let response = files(&owner_jwt, "content", attachment)
        .header("Range", "bytes=1-1")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()["content-range"], "bytes 1-1/2");
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"i");
    provider.await.unwrap();

    // Retain the bodies on the server side so that a fast network reader
    // cannot mask a rejection while two downloads are still outstanding.
    let mut pending = Vec::new();
    for _ in 0..3 {
        let (port, provider) = imap::fixture::serve_browser().await;
        save_protocol(&pool, service, protocol(port, "tls")).await;
        let request = files(&owner_jwt, "content", attachment).build().unwrap();
        let request = axum::http::Request::get(request.url().as_str())
            .header("Authorization", format!("Bearer {owner_jwt}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = tower_service::Service::call(&mut downloads, request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        pending.push(response.into_body());
        provider.await.unwrap();
    }
    for body in pending {
        assert_eq!(axum::body::to_bytes(body, 2).await.unwrap().as_ref(), b"hi");
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.mail_inbound_receipts WHERE agent_id=$1"
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    // Indexed reads have their own generation and consent boundary.
    indexed::exercise(&pool, &encryption, agent, account, service, &format!("mail-editor-{mark}"))
        .await
        .unwrap();
    check_delivery(&pool, &encryption, agent, account, &format!("mail-editor-{mark}"))
        .await
        .unwrap();

    // Historical approvals already contain the exact MIME. A lost final SMTP
    // response must never let a repeated web request submit a second copy.
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code IN ('MAIL_EDIT','PERMISSION_DECIDE','WORK_ACCESS')",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    for lost in [true, false] {
        let delivery = Uuid::new_v4();
        let message_id = format!("<galaris-{delivery}@example.test>");
        let raw = format!("Message-ID: {message_id}\r\nSubject: synthetic\r\n\r\naccusé\r\n");
        let (port, archive, copy) = imap::fixture::serve_archive().await;
        let (smtp_port, server_delivery, bytes) = imap::fixture::serve_delivery(lost).await;
        let mut config = protocol(port, "tls");
        config["settings"]["smtp_port"] = json!(smtp_port.to_string());
        config["settings"]["smtp_security"] = json!("starttls");
        // The folder restriction used by the browser excludes Sent.
        config["param_map"].as_object_mut().unwrap().remove("allowed_mailboxes");
        save_protocol(&pool, service, config).await;
        sqlx::query("INSERT INTO public.mail_outbound_deliveries
            (id,agent_id,connection_id,sender_address,to_addresses,bcc_addresses,raw_message,idempotency_key,
             payload_fingerprint,rfc_message_id,ai_disclosure_version,status,approver_user_id,
             approval_required,accepted_recipients,rejected_recipients)
            VALUES($1,$2,$3,'fixture@example.test',$4,$5,$6,$7,'fixture',$9,'1',
                   'pending_approval',$8,true,0,0)")
            .bind(delivery).bind(agent).bind(account).bind(json!(["owner@example.test"]))
            .bind(json!(["blind@example.test"])).bind(raw.as_bytes()).bind(delivery.to_string())
            .bind(owner).bind(&message_id).execute(&pool).await.unwrap();
        let approve = format!(
            "{}/outbound/{delivery}/approve",
            endpoint.trim_end_matches("/connections")
        );
        let submit = || http.post(&approve).bearer_auth(&owner_jwt).send();
        let response = submit().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let receipt = response.json::<Value>().await.unwrap();
        let sent = bytes.await.unwrap();
        assert_eq!(sent, raw.as_bytes());
        server_delivery.await.unwrap();
        if lost {
            assert_eq!(receipt["status"], "uncertain");
            archive.abort();
        } else {
            assert_eq!(receipt["status"], "sent");
            assert_eq!(receipt["accepted_recipients"], 1);
            assert_eq!(receipt["rejected_recipients"], 1);
            assert_eq!(copy.await.unwrap(), sent);
            archive.await.unwrap();
        }
        assert_eq!(submit().await.unwrap().status(), StatusCode::CONFLICT);
        sqlx::query("DELETE FROM public.mail_outbound_deliveries WHERE id=$1")
            .bind(delivery)
            .execute(&pool)
            .await
            .unwrap();
    }
    personal::exercise(
        &pool,
        &http,
        endpoint.trim_end_matches("/api/mail/connections"),
        service,
        agent,
        owner,
        other,
        &owner_jwt,
        &other_jwt,
        &api_token,
        &encryption,
        &message,
    )
    .await;
    let (port, provider, on_list, resume) = imap::fixture::serve_paused().await;
    save_protocol(&pool, service, protocol(port, "tls")).await;
    let request = tokio::spawn(http.get(&uri).bearer_auth(&owner_jwt).send());
    timeout(Duration::from_secs(3), on_list)
        .await
        .unwrap()
        .unwrap();
    // Rotation must not wait for the remote server, and the reply obtained
    // with an old credential must not reach the UI.
    timeout(
        Duration::from_secs(2),
        set_password(&pool, account, &encryption, "rotated synthetic secret"),
    )
    .await
    .unwrap();
    resume.send(()).unwrap();
    assert_eq!(
        request.await.unwrap().unwrap().status(),
        StatusCode::CONFLICT
    );
    provider.await.unwrap();
    set_password(&pool, account, &encryption, "synthetic secret").await;

    let (port, provider, on_list, resume) = imap::fixture::serve_paused().await;
    save_protocol(&pool, service, protocol(port, "tls")).await;
    let request = tokio::spawn(http.get(&uri).bearer_auth(&owner_jwt).send());
    timeout(Duration::from_secs(3), on_list)
        .await
        .unwrap()
        .unwrap();
    timeout(
        Duration::from_secs(2),
        sqlx::query("UPDATE public.user_refresh_sessions SET revoked_at=now() WHERE family_id=$1")
            .bind(&family)
            .execute(&pool),
    )
    .await
    .unwrap()
    .unwrap();
    resume.send(()).unwrap();
    let late = request.await.unwrap().unwrap();
    assert_eq!(late.status(), StatusCode::UNAUTHORIZED);
    assert!(!late.text().await.unwrap().contains("Envoy"));
    provider.await.unwrap();

    cancellation.cancel();
    server.await.unwrap();
    for (table, field, key) in [
        ("connection_params", "connection_id", account),
        ("connections", "id", account),
        ("services", "id", service),
        ("agents", "id", agent),
        ("titles", "id", title),
        ("user_tokens", "user_id", owner),
        ("user_refresh_sessions", "user_id", owner),
        ("assignments", "role_id", role),
        ("role_privileges", "role_id", role),
        ("roles", "id", role),
        ("users", "id", owner),
        ("users", "id", other),
    ] {
        sqlx::query(&format!("DELETE FROM public.{table} WHERE {field}=$1"))
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    }
}

async fn check_delivery(
    pool: &PgPool,
    key: &Encryption,
    agent: i32,
    account: i32,
    code: &str,
) -> Result<(), sqlx::Error> {
    use crate::{
        app::services::native_capabilities::mail::{Change, Read},
        bridge::mail::agent::Plan,
    };
    let mut tx = pool.begin().await?;
    let args = json!({"service_code":code,"account_email":"fixture@example.test",
        "to":["receiver@example.test"],"subject":"Synthetic approval","body":"Test",
        "idempotency_key":"synthetic.revalidation"});
    let plan = Box::pin(Plan::prepare(&mut tx, key, agent, Read::Change(Change::Send), &args))
        .await.unwrap();
    let proposal = plan.proposal().unwrap();
    assert!(Box::pin(plan.revalidate(&mut tx, key, agent, &args)).await.unwrap());
    Box::pin(proposal.validate(&mut tx, key, agent)).await.unwrap();

    // Neither a late response nor a stale approval may recreate a missing
    // reservation, even when the caller keeps its transaction open.
    sqlx::query("DELETE FROM public.mail_outbound_deliveries WHERE id=$1")
        .bind(proposal.delivery.unwrap()).execute(&mut *tx).await?;
    assert!(Box::pin(plan.revalidate(&mut tx, key, agent, &args)).await.is_err());
    assert!(Box::pin(proposal.validate(&mut tx, key, agent)).await.is_err());
    let reserved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.mail_outbound_deliveries
         WHERE connection_id=$1 AND idempotency_key='synthetic.revalidation')",
    )
    .bind(account)
    .fetch_one(&mut *tx)
    .await?;
    assert!(!reserved);
    tx.rollback().await
}

fn protocol(port: u16, security: &str) -> Value {
    json!({
        "settings":{"imap_host":"127.0.0.1","imap_port":port.to_string(),"imap_security":security,
            "smtp_host":"127.0.0.1","connect_timeout_s":"2","operation_timeout_s":"5"},
        "param_map":{"email_address":"email","imap_username":"email","imap_password":"password",
            "smtp_username":"email","smtp_password":"password","allowed_mailboxes":"folders","approver_user_id":""},
    })
}

async fn save_protocol(pool: &PgPool, service: i32, protocol: Value) {
    sqlx::query("UPDATE public.services SET mail_config=$2 WHERE id=$1")
        .bind(service)
        .bind(protocol)
        .execute(pool)
        .await
        .unwrap();
}

async fn set_password(pool: &PgPool, account: i32, encryption: &Encryption, secret: &str) {
    sqlx::query("UPDATE public.connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='password'")
        .bind(account).bind(encryption.encrypt(secret)).execute(pool).await.unwrap();
}

async fn insert_person(pool: &PgPool, email: &str, role: i32) -> i32 {
    let id = sqlx::query_scalar("INSERT INTO public.users (email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id")
        .bind(email).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    id
}
