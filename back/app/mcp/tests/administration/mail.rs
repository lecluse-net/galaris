use super::*;
use crate::{
    bridge::mail::agent::{serve_mail, serve_smtp},
    core::params::crypto::Encryption,
};
use tokio::time::{Duration, timeout};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    key: &Encryption,
    session: &str,
    approvals: &str,
    role: i32,
) -> Result<(), sqlx::Error> {
    for (name, revoke, start_tls) in [
        ("mail_list_mailboxes", false, false),
        ("mail_list_mailboxes", true, false),
        ("mail_connection_status", false, true),
        ("mail_connection_status", false, false),
        ("mail_connection_status", true, true),
        ("mail_search", false, false),
        ("mail_search", false, true),
        ("mail_search", true, false),
    ] {
        let status = name == "mail_connection_status";
        let search = name == "mail_search";
        let (port, server, paused, resume) = serve_mail(search, search && !revoke).await;
        let (smtp_port, smtp, done) = serve_smtp(start_tls, status && !revoke).await;
        let (code, service, account) = crate::bridge::mail::agent::fixture::account(
            pool, key, agent, port, smtp_port, start_tls,
        )
        .await?;
        let legacy = if search && start_tls {
            // Python persists a header without a configuration fingerprint until
            // the first authorization attempt. A fresh search must preserve its id.
            let summary = json!({
                "ref":"m1_eyJtYWlsYm94IjoiSU5CT1giLCJ1aWRfdmFsaWRpdHkiOjcwMSwidWlkIjoyM30",
                "subject":"Test de réception","from_name":"Sender","from_address":"sender@example.test",
                "to_addresses":["fixture@example.test"],"message_id":"<test-23@example.test>",
                "date":null,"seen":false,"flagged":true,"has_attachments":true
            });
            let id: Uuid = sqlx::query_scalar("INSERT INTO mail_inbound_receipts
                (id,connection_id,agent_id,agent_label,message_ref,sender_address,subject,summary,
                 known_contact,dispatch_requested,status,waiting_contexts)
                VALUES(gen_random_uuid(),$1,$2,'Fixture',$3::jsonb->>'ref',$3->>'from_address',$3->>'subject',
                $3,false,false,'received','[]'::jsonb) RETURNING id")
                .bind(account).bind(agent).bind(&summary).fetch_one(pool).await?;
            Some((id, summary))
        } else {
            None
        };
        let invoke = |email: &str| {
            let mut args = json!({"service_code":code,"account_email":email});
            if search {
                args["limit"] = json!(1);
                args["subject"] = json!("Test");
                args["since"] = json!("2025-02-01");
                args["unread"] = json!(true);
            }
            modern(
                client,
                url,
                token,
                "tools/call",
                json!({"name":name,"arguments":args}),
            )
        };
        let listed = response(
            modern(client, url, token, "tools/list", json!({})),
            StatusCode::OK,
        )
        .await;
        assert!(
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == name)
        );
        let wrong = response(invoke("different@example.test"), StatusCode::OK).await;
        assert_eq!(wrong["result"]["isError"], true);
        let pending = tokio::spawn(response(invoke("fixture@example.test"), StatusCode::OK));
        timeout(Duration::from_secs(5), paused)
            .await
            .unwrap()
            .unwrap();
        if revoke {
            timeout(
                Duration::from_secs(2),
                sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                    .bind(account)
                    .execute(pool),
            )
            .await
            .unwrap()?;
        }
        resume.send(()).unwrap();
        let reply = pending.await.unwrap();
        let _ = done.send(());
        smtp.await.unwrap();
        assert_eq!(reply["result"]["isError"], revoke, "{reply}");
        let receipts: Vec<(Uuid, serde_json::Value)> = sqlx::query_as("SELECT id,summary FROM mail_inbound_receipts WHERE connection_id=$1 AND status='received' AND NOT dispatch_requested AND content IS NULL")
            .bind(account).fetch_all(pool).await?;
        assert_eq!(receipts.len(), usize::from(search && !revoke));
        if revoke {
            assert!(!reply.to_string().contains("INBOX"));
            assert!(!reply.to_string().contains("sender@example.test"));
        } else if search {
            let page = &reply["result"]["structuredContent"];
            let mut expected = receipts[0].1.clone();
            if let Some(original) = legacy {
                // The live IMAP page includes thread and label metadata. A legacy
                // receipt must keep its original identity and unmodified summary.
                assert_eq!(receipts[0], original);
                expected["in_reply_to"] = json!(null);
                expected["references"] = json!([]);
                expected["labels"] = json!([]);
            }
            assert_eq!(page["messages"], json!([expected]));
            assert_eq!(page["truncated"], true);
            assert!(page["next_cursor"].as_str().unwrap().starts_with("c1_"));
            let item = &page["messages"][0];
            assert_eq!(item["subject"], "Test de réception");
            assert_eq!(item["from_address"], "sender@example.test");
            assert_eq!(item["message_id"], "<test-23@example.test>");
            assert_eq!(item["flagged"], true);
            assert_eq!(item["seen"], false);
            assert_eq!(item["has_attachments"], true);
            let get = |offset: i32, meta: Value| {
                modern(
                    client,
                    url,
                    token,
                    "tools/call",
                    json!({"name":"mail_get","_meta":meta,"arguments":{"service_code":code,"account_email":"fixture@example.test",
                    "message_ref":item["ref"],"body_offset":offset,"body_limit":5}}),
                )
            };
            let meta = if start_tls {
                let pending = response(get(0, json!({})), StatusCode::OK).await;
                let meta = pending["result"]["_meta"].clone();
                let control = &meta["galaris.authorization/v1"];
                assert_eq!(control["status"], "pending", "{pending}");
                let request: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
                let approve = || {
                    client
                        .post(format!("{approvals}/{request}/answer"))
                        .bearer_auth(session)
                        .json(&json!({"approved":true}))
                };
                sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                    .bind(account)
                    .execute(pool)
                    .await?;
                assert!(!approve().send().await.unwrap().status().is_success());
                sqlx::query("UPDATE connections SET active=true WHERE id=$1")
                    .bind(account)
                    .execute(pool)
                    .await?;
                assert_eq!(response(approve(), StatusCode::OK).await["accepted"], true);
                assert!(sqlx::query_scalar::<_, bool>(
                    "SELECT content IS NULL AND work_id IS NULL AND NOT dispatch_requested
                     FROM mail_inbound_receipts WHERE id=$1",
                ).bind(receipts[0].0).fetch_one(pool).await?);
                meta
            } else {
                sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'mail_process',false,'disabled')")
                .bind(account).execute(pool).await?;
                let denied = response(get(0, json!({})), StatusCode::OK).await;
                assert_eq!(denied["result"]["isError"], true);
                sqlx::query("UPDATE public.connection_function_state SET enabled=true,state='enabled' WHERE connection_id=$1 AND function_name='mail_process'").bind(account).execute(pool).await?;
                json!({})
            };
            let first = response(get(0, meta), StatusCode::OK).await;
            let first = &first["result"]["structuredContent"];
            assert_eq!(first["body"], "hello", "{first}");
            assert_eq!(first["next_body_offset"], 5);
            assert_eq!(first["untrusted_content"], true);
            assert_eq!(first["attachments"][0]["size"], 2);
            assert_eq!(
                first["attachments"][0]["uri"],
                format!(
                    "{code}://account/{account}/attachment/{}/part-3/demo%20file.txt",
                    item["ref"].as_str().unwrap()
                )
            );
            let tail = response(get(6, json!({})), StatusCode::OK).await;
            assert_eq!(tail["result"]["structuredContent"]["body"], "world");
            let stored: Value = sqlx::query_scalar(
                "SELECT content FROM mail_inbound_receipts WHERE id=$1 AND status='authorized'
                 AND read_at IS NOT NULL AND authorized_at IS NOT NULL AND work_id IS NULL AND NOT dispatch_requested",
            ).bind(receipts[0].0).fetch_one(pool).await?;
            assert_eq!(&stored, first);
            if start_tls {
                let root = approvals.strip_suffix("/services/action-authorizations").unwrap();
                Box::pin(admission(pool, client, root, session, role, agent, receipts[0].0)).await?;
            }
            sqlx::query("DELETE FROM mail_inbound_receipts WHERE id=$1")
                .bind(receipts[0].0).execute(pool).await?;
            let actions=sqlx::query("DELETE FROM service_action_authorizations WHERE connection_id=$1 AND capability_name='mail_process' AND status='completed'").bind(account).execute(pool).await?;
            assert_eq!(actions.rows_affected(), u64::from(start_tls));
            sqlx::query("DELETE FROM connection_function_state WHERE connection_id=$1")
                .bind(account)
                .execute(pool)
                .await?;
        } else if status {
            assert_eq!(
                reply["result"]["structuredContent"],
                json!({
                    "service_code":code,"email_address":"fixture@example.test",
                    "smtp_ok":true,"imap_ok":true,"mailboxes":1,"sent_mailbox":null,"trash_mailbox":null
                })
            );
        } else {
            let folders = reply["result"]["structuredContent"]["result"]
                .as_array()
                .unwrap();
            assert_eq!(folders.len(), 1);
            assert_eq!(folders[0]["name"], "INBOX");
            assert!(folders[0].get("label").is_none());
        }
        server.await.unwrap();
        crate::bridge::mail::agent::fixture::cleanup(pool, service, account).await?;
    }
    Box::pin(edits(
        pool, client, url, token, agent, key, session, approvals,
    ))
    .await?;
    Box::pin(shared_flags(
        pool, client, url, token, agent, key, session, approvals,
    ))
    .await?;
    Box::pin(smtp(
        pool, client, url, token, agent, key, session, approvals,
    ))
    .await?;
    Ok(())
}

async fn admission(
    pool: &PgPool, client: &Client, root: &str, session: &str, role: i32, agent: i32, receipt: Uuid,
) -> Result<(), sqlx::Error> {
    let admit = || client.post(format!("{root}/mail/inbound/{receipt}/admit"))
        .bearer_auth(session).json(&json!({"paused":true}));
    // Permission to approve processing alone cannot dispatch a Work.
    response(admit(), StatusCode::FORBIDDEN).await;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='MAIL_EDIT'")
        .bind(role).execute(pool).await?;
    // Admission checks a usable execution profile even for a paused Work.
    let code = format!("mail-{}", receipt.simple());
    let previous: Option<i32> = sqlx::query_scalar("SELECT profile_id FROM agents WHERE id=$1")
        .bind(agent).fetch_one(pool).await?;
    sqlx::query("WITH p AS (INSERT INTO llm_providers(name,base_url,is_active)
            VALUES($1,'https://mail-model.invalid/v1',true) RETURNING id),
        m AS (INSERT INTO llms(llm_provider_id,code,llm_name,label)
            SELECT id,$1,'synthetic-mail',$1 FROM p RETURNING id),
        profile AS (INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
            SELECT $1,'Mail admission',now(),now(),id FROM m RETURNING id)
        UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$2")
        .bind(&code).bind(agent).execute(pool).await?;
    let created = response(admit(), StatusCode::CREATED).await;
    assert_eq!(response(admit(), StatusCode::OK).await, created);
    let work: Uuid = sqlx::query_scalar(
        "SELECT w.id FROM mail_inbound_receipts r JOIN work w ON w.id=r.work_id
         WHERE r.id=$1 AND r.status='admitted' AND r.dispatch_requested AND w.paused
           AND r.agent_id=w.agent_id AND w.agent_id=$2",
    ).bind(receipt).bind(agent).fetch_one(pool).await?;
    assert_eq!(created["work_uri"], format!("galaris://work/{work}"));
    sqlx::query("DELETE FROM work WHERE id=$1").bind(work).execute(pool).await?;
    sqlx::query("UPDATE agents SET profile_id=$1 WHERE id=$2")
        .bind(previous).bind(agent).execute(pool).await?;
    for sql in ["DELETE FROM llm_profiles WHERE code=$1", "DELETE FROM llms WHERE code=$1",
        "DELETE FROM llm_providers WHERE name=$1"] {
        sqlx::query(sql).bind(&code).execute(pool).await?;
    }
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id IN
        (SELECT id FROM privileges WHERE code='MAIL_EDIT')").bind(role).execute(pool).await?;
    Ok(())
}

async fn edits(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    key: &Encryption,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    use crate::bridge::mail::agent::{fixture, serve_edits};
    let (port, server) = serve_edits().await;
    let (code, service, account) = fixture::account(pool, key, agent, port, 1, false).await?;
    sqlx::query("UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='allowed_mailboxes'")
        .bind(account).bind(json!(["INBOX","Bin","Archive"]).to_string()).execute(pool).await?;
    let reference = "m1_eyJtYWlsYm94IjoiSU5CT1giLCJ1aWRfdmFsaWRpdHkiOjcwMSwidWlkIjoyM30";
    for (name, mut args) in [
        ("mail_set_flags", json!({"seen":true,"flagged":false})),
        ("mail_move", json!({"mailbox":"Archive"})),
        ("mail_trash", json!({})),
    ] {
        args["service_code"] = json!(code);
        args["message_ref"] = json!(reference);
        let invoke = |args: &Value, meta: &Value| {
            legacy(
                client,
                url,
                token,
                "tools/call",
                json!({"name":name,"arguments":args,"_meta":meta}),
            )
        };
        let pending = response(invoke(&args, &json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        let control = &meta["galaris.authorization/v1"];
        assert_eq!(control["status"], "pending", "{name}: {pending}");
        let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
        let approved = response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(approved["accepted"], true);
        if name == "mail_set_flags" {
            let mut changed = args.clone();
            changed["seen"] = json!(false);
            assert_eq!(
                response(invoke(&changed, meta), StatusCode::OK).await["result"]["isError"],
                true
            );
        }
        let done = response(invoke(&args, meta), StatusCode::OK).await;
        let result = &done["result"]["structuredContent"];
        assert_eq!(result["ref"], reference, "{name}: {done}");
        assert_eq!(
            result["state"],
            if name == "mail_set_flags" {
                "flags-updated"
            } else {
                "moved"
            }
        );
        if name == "mail_set_flags" {
            assert_eq!(result["seen"], true);
            assert_eq!(result["flagged"], false);
        }
        assert_eq!(result["new_ref"].is_string(), name == "mail_move");
        let replay = response(invoke(&args, meta), StatusCode::OK).await;
        assert_eq!(&replay["result"]["structuredContent"], result);
    }
    server.await.unwrap();
    let done = sqlx::query(
        "DELETE FROM service_action_authorizations WHERE connection_id=$1 AND status='completed'",
    )
    .bind(account)
    .execute(pool)
    .await?;
    assert_eq!(done.rows_affected(), 3);
    fixture::cleanup(pool, service, account).await
}

async fn shared_flags(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    key: &Encryption,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    use crate::bridge::mail::agent::{fixture, serve_flags};
    let (port, server) = serve_flags().await;
    let (code, service, account) = fixture::account(pool, key, agent, port, 1, false).await?;
    let owner: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await?;
    sqlx::query("UPDATE connections SET agent_id=NULL,user_id=$2 WHERE id=$1")
        .bind(account)
        .bind(owner)
        .execute(pool)
        .await?;
    let share = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO share_configs(id,resource_kind,created_by) VALUES($1,'mail_folder',$2)",
    )
    .bind(share)
    .bind(owner)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO connection_resource_shares(share_id,connection_id,resource_kind,locator)
            VALUES($1,$2,'mail_folder','INBOX')",
    )
    .bind(share)
    .bind(account)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(agent).execute(pool).await?;
    let reference = "m1_eyJtYWlsYm94IjoiSU5CT1giLCJ1aWRfdmFsaWRpdHkiOjcwMSwidWlkIjoyM30";
    let args = json!({"service_code":code,"account_email":"fixture@example.test","message_ref":reference,"seen":true,"flagged":false});
    let invoke = |meta: &Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"mail_set_flags","arguments":args,"_meta":meta}),
        )
    };
    assert_eq!(
        response(invoke(&json!({})), StatusCode::OK).await["result"]["isError"],
        true
    );
    let access = |value| {
        sqlx::query("UPDATE share_grants SET can_write=$2 WHERE share_id=$1")
            .bind(share)
            .bind(value)
            .execute(pool)
    };
    access(true).await?;
    let pending = response(invoke(&json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let control = &meta["galaris.authorization/v1"];
    assert_eq!(control["status"], "pending", "{pending}");
    let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
    let approve = || {
        client
            .post(format!("{approvals}/{id}/answer"))
            .bearer_auth(session)
            .json(&json!({"approved":true}))
    };
    access(false).await?;
    assert!(!approve().send().await.unwrap().status().is_success());
    access(true).await?;
    assert_eq!(response(approve(), StatusCode::OK).await["accepted"], true);
    access(false).await?;
    assert_eq!(
        response(invoke(meta), StatusCode::OK).await["result"]["isError"],
        true
    );
    access(true).await?;
    let done = response(invoke(meta), StatusCode::OK).await;
    assert_eq!(
        done["result"]["structuredContent"]["state"], "flags-updated",
        "{done}"
    );
    server.await.unwrap();
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    fixture::cleanup(pool, service, account).await
}

async fn smtp(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    key: &Encryption,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    use crate::bridge::mail::agent::{fixture, serve_outgoing};
    for (name, lost) in [
        ("mail_send", false),
        ("mail_send", true),
        ("mail_reply", false),
        ("mail_forward", false),
    ] {
        let replying = name == "mail_reply";
        let (port, server, submitted) = serve_outgoing(lost, replying).await;
        let mut original = if replying {
            Some(crate::bridge::mail::agent::serve_reply().await)
        } else if name != "mail_send" {
            Some(serve_mail(true, true).await)
        } else {
            None
        };
        let archive = if name == "mail_send" && !lost {
            Some(crate::bridge::mail::agent::serve_archive().await)
        } else {
            None
        };
        let imap = original
            .as_ref()
            .map_or_else(|| archive.as_ref().map_or(1, |s| s.0), |s| s.0);
        let (code, service, account) = fixture::account(pool, key, agent, imap, port, true).await?;
        let reviewer = if archive.is_some() {
            let email = format!("reviewer-{}@example.test", Uuid::new_v4());
            let person:i32=sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id")
                .bind(&email).fetch_one(pool).await?;
            let role:i32=sqlx::query_scalar("INSERT INTO public.assignments(user_id,role_id,is_default)
                SELECT $1,r.role_id,true FROM public.agents a JOIN public.assignments r ON r.user_id=a.user_id AND r.is_default WHERE a.id=$2 RETURNING role_id")
                .bind(person).bind(agent).fetch_one(pool).await?;
            sqlx::query("UPDATE services SET connection_schema=jsonb_set(connection_schema,'{params,approver_user_id}','{\"type\":\"string\"}'::jsonb) WHERE id=$1")
                .bind(service).execute(pool).await?;
            sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'approver_user_id',$2)").bind(account).bind(person.to_string()).execute(pool).await?;
            let signing = crate::core::params::auth_key(pool, key).await.unwrap();
            let jwt=jsonwebtoken::encode(&jsonwebtoken::Header::default(),&json!({"sub":email,"user_id":person,"role_id":role,"exp":chrono::Utc::now().timestamp()+180}),
                &jsonwebtoken::EncodingKey::from_secret(signing.as_bytes()).expect("valid test signing key")).unwrap();
            Some((person, jwt))
        } else {
            None
        };
        if archive.is_some() {
            sqlx::query("UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='allowed_mailboxes'")
            .bind(account).bind(json!(["INBOX","Sent"]).to_string()).execute(pool).await?;
        }
        let mut args = json!({"service_code":code,"to":["owner@example.test"],"bcc":["blind@example.test"],
            "subject":"Résumé de la fixture","body":"Synthetic delivery.","html_body":"<body>Mail</body>","idempotency_key":"test.delivery"});
        let original_server = if let Some((_, server, paused, resume)) = original.take() {
            let search = legacy(
                client,
                url,
                token,
                "tools/call",
                json!({"name":"mail_search","arguments":{"service_code":code,
                "subject":"Test","since":"2025-02-01","unread":true,"limit":1}}),
            );
            let fetch = tokio::spawn(response(search, StatusCode::OK));
            timeout(Duration::from_secs(8), paused)
                .await
                .unwrap()
                .unwrap();
            resume.send(()).unwrap();
            let page = fetch.await.unwrap();
            let reference = &page["result"]["structuredContent"]["messages"][0]["ref"];
            sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'mail_process',true,'enabled')")
                .bind(account).execute(pool).await?;
            if replying {
                // A reference alone grants no read access. After processing is
                // enabled the server must observe the exact header and body.
                let deleted = sqlx::query(
                    "DELETE FROM mail_inbound_receipts
                    WHERE connection_id=$1 AND status='received' AND authorized_at IS NULL",
                )
                .bind(account)
                .execute(pool)
                .await?;
                assert_eq!(deleted.rows_affected(), 1);
            } else {
                let content = response(
                    legacy(
                        client,
                        url,
                        token,
                        "tools/call",
                        json!({"name":"mail_get","arguments":{"service_code":code,
                        "message_ref":reference,"body_limit":5}}),
                    ),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(content["result"]["structuredContent"]["body"], "hello");
                args["include_original_attachments"] = json!(true);
            }
            args["message_ref"] = reference.clone();
            let map = args.as_object_mut().unwrap();
            map.remove("subject");
            if replying {
                map.remove("to");
                map.remove("bcc");
                map.insert("additional_to".to_owned(), json!(["extra@example.test"]));
            }
            Some(server)
        } else {
            None
        };
        let invoke = |args: &Value, meta: &Value| {
            legacy(
                client,
                url,
                token,
                "tools/call",
                json!({"name":name,"arguments":args,"_meta":meta}),
            )
        };
        // A misspelled attachment must not silently turn into a different
        // delivery. The same idempotency key is still usable after correction.
        let mut malformed = args.clone();
        malformed["attachment"] = json!("file://synthetic-private");
        let refused = response(invoke(&malformed, &json!({})), StatusCode::OK).await;
        assert_eq!(refused["result"]["isError"], true, "{name}");
        let text = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("unknown fields") && !text.contains("synthetic-private"));
        assert!(refused["result"]["_meta"]["galaris.authorization/v1"].is_null());
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM mail_outbound_deliveries WHERE connection_id=$1",
        ).bind(account).fetch_one(pool).await?;
        assert_eq!(count, 0);
        let pending = response(invoke(&args, &json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        let control = &meta["galaris.authorization/v1"];
        assert_eq!(control["status"], "pending", "{pending}");
        let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
        let frozen:Vec<u8>=sqlx::query_scalar("SELECT raw_message FROM mail_outbound_deliveries WHERE authorization_id=$1 AND status='claimed'").bind(id).fetch_one(pool).await?;
        {
            let mime = mail_parser::MessageParser::default()
                .parse(frozen.as_slice())
                .unwrap();
            assert_eq!(
                mime.subject(),
                Some(match name {
                    "mail_reply" => "Re: Test de réception",
                    "mail_forward" => "Fwd: Test de réception",
                    _ => "Résumé de la fixture",
                })
            );
            if replying {
                assert!(
                    mime.header_raw("To")
                        .unwrap()
                        .contains("extra@example.test")
                );
                assert!(
                    mime.header_raw("In-Reply-To")
                        .unwrap()
                        .contains("<test-23@example.test>")
                )
            }
            if name == "mail_forward" {
                use mail_parser::MimeHeaders;
                assert!(mime.body_text(0).unwrap().contains("hello world"));
                assert_eq!(mime.attachment_count(), 1);
                let file = mime.attachment(0).unwrap();
                assert_eq!(file.attachment_name(), Some("demo file.txt"));
                assert_eq!(file.contents(), b"hi");
            }
            assert!(mime.bcc().is_none());
            assert!(!String::from_utf8_lossy(&frozen).contains("blind@example.test"));
            for text in [mime.body_text(0).unwrap(), mime.body_html(0).unwrap()] {
                assert!(text.contains("Ce message a été envoyé"));
                assert!(text.contains("This message was sent"));
            }
        }
        // The authorized MIME is now frozen. The server is deliberately
        // offline for approval, submission and both idempotent replays.
        if let Some(origin) = original_server {
            origin.await.unwrap();
            let body: String = sqlx::query_scalar(
                "SELECT content->>'body' FROM mail_inbound_receipts
                 WHERE connection_id=$1 AND authorized_at IS NOT NULL AND read_at IS NOT NULL",
            )
            .bind(account)
            .fetch_one(pool)
            .await?;
            assert_eq!(body, "hello world");
        }
        let decider = if let Some((person, jwt)) = &reviewer {
            let assigned: i32 = sqlx::query_scalar(
                "SELECT approver_user_id FROM service_action_authorizations WHERE id=$1",
            )
            .bind(id)
            .fetch_one(pool)
            .await?;
            assert_eq!(assigned, *person);
            response(
                client
                    .post(format!("{approvals}/{id}/answer"))
                    .bearer_auth(session)
                    .json(&json!({"approved":true})),
                StatusCode::CONFLICT,
            )
            .await;
            jwt.as_str()
        } else {
            session
        };
        let approved = response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(decider)
                .json(&json!({"approved":true})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(approved["accepted"], true);
        let mut changed = args.clone();
        changed[if replying { "additional_to" } else { "to" }] = json!(["other@example.test"]);
        assert_eq!(
            response(invoke(&changed, meta), StatusCode::OK).await["result"]["isError"],
            true
        );
        let done = response(invoke(&args, meta), StatusCode::OK).await;
        let result = &done["result"]["structuredContent"];
        assert_eq!(
            result["status"],
            if lost { "uncertain" } else { "sent" },
            "{done}"
        );
        if !lost {
            assert_eq!(result["accepted_recipients"], 1);
            assert_eq!(result["rejected_recipients"], 1)
        }
        assert_eq!(submitted.await.unwrap(), frozen);
        server.await.unwrap();
        if let Some((_, worker, copy)) = archive {
            assert!(
                result["detail"]
                    .as_str()
                    .unwrap()
                    .contains("Sent copy verified")
            );
            worker.await.unwrap();
            assert_eq!(copy.await.unwrap(), frozen);
        }
        for again in [meta, &json!({})] {
            let replay = response(invoke(&args, again), StatusCode::OK).await;
            assert_eq!(&replay["result"]["structuredContent"], result);
        }
        let final_state: String = sqlx::query_scalar(
            "DELETE FROM mail_outbound_deliveries WHERE authorization_id=$1 RETURNING status",
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
        assert_eq!(result["status"], final_state);
        sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM mail_inbound_receipts WHERE connection_id=$1")
            .bind(account)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM connection_function_state WHERE connection_id=$1")
            .bind(account)
            .execute(pool)
            .await?;
        fixture::cleanup(pool, service, account).await?;
        if let Some((person, _)) = reviewer {
            sqlx::query("DELETE FROM assignments WHERE user_id=$1")
                .bind(person)
                .execute(pool)
                .await?;
            sqlx::query("DELETE FROM users WHERE id=$1")
                .bind(person)
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}
