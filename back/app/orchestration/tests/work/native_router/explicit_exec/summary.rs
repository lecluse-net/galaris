use super::*;
const PROGRESS: &str = "The synthetic preference is saved.";

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration database"]
async fn postgres_work_http_memory_summary_rechecks_private_chat_and_journals_calls() {
    explicit_journey(Journey::Summary(Uuid::new_v4())).await;
}

pub(super) async fn journey(
    pool: &PgPool,
    provider: &Provider,
    base: &str,
    token: &str,
    agent: i32,
    owner: i32,
    room: Uuid,
    key: &Encryption,
    attachment: Arc<Mutex<String>>,
) {
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('memory','Memory','','{}'),('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code IN ('chat','memory')").bind(agent).execute(pool).await.unwrap();
    let (connection,service):(i32,i32)=sqlx::query_as("SELECT c.id,s.id FROM connections c JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='chat'")
        .bind(agent).fetch_one(pool).await.unwrap();
    let sender = Uuid::new_v4();
    let assistant = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name) VALUES($1,$2,$3,$4,'Example')")
        .bind(sender).bind(service).bind(owner).bind(format!("user:{owner}")).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai) VALUES($1,$2,$3,$4,'Assistant',true)")
        .bind(assistant).bind(service).bind(agent).bind(format!("agent:{agent}")).execute(pool).await.unwrap();
    let topic = Uuid::new_v4();
    let manual = Uuid::new_v4();
    sqlx::query("INSERT INTO topics(id,title) VALUES($1,'Synthetic preferences'),($2,'Synthetic colours')")
        .bind(topic).bind(manual).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type,topic_id)
        VALUES($1,$2,$3,'Fixture','direct','text',$4)")
        .bind(room).bind(connection).bind(format!("archive-{room}")).bind(topic).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'owner'),($1,$3,'member')")
        .bind(room).bind(sender).bind(assistant).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,messenger_room_id,platform,remote_message_id,direction,status,requester_user_id,sender_messenger_user_id,text,topic_id,topic_overridden)
        VALUES(gen_random_uuid(),$1,$2,$3,'internal',gen_random_uuid()::text,'inbound','admitted',$4,$5,'Retain my preference for cyan.',$6,true)")
        .bind(connection).bind(service).bind(room).bind(owner).bind(sender).bind(manual).execute(pool).await.unwrap();

    sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,messenger_room_id,platform,remote_message_id,direction,status,requester_user_id,sender_messenger_user_id,text,created_at)
        VALUES(gen_random_uuid(),$1,$2,$3,'internal',gen_random_uuid()::text,'outbound','sent',$4,$5,'Which colour?',now()-interval '30 seconds')")
        .bind(connection).bind(service).bind(room).bind(owner).bind(assistant).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
        WHERE a.user_id=$1 AND a.is_default AND p.code IN ('CHAT_SEND','DOCUMENT_ACCESS') ON CONFLICT DO NOTHING",
    )
    .bind(owner)
    .execute(pool)
    .await
    .unwrap();
    for revoke in [true, false] {
        let created=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json")
            .header("X-Editorial-Profile-Version","1").json(&json!({"label":"Remember a preference","agent_id":agent,
            "objective":"<p>Please explicitly retain the preference from our private chat.</p>","forced_route":"EXEC"})),StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        native_text::historical::forced(pool, work).await;
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        if revoke {
            sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1 AND user_id=$2")
                .bind(room)
                .bind(sender)
                .execute(pool)
                .await
                .unwrap();
        }
        provider.release.add_permits(1);
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if full["status"] != "EXEC" {
                    assert_eq!(
                        full["status"],
                        if revoke { "ERROR" } else { "SUCCESS" },
                        "{full}"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(physical_calls(pool, work).await, if revoke { 5 } else { 8 });
        let facts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memory_sources s JOIN memory_items i ON s.item_id=i.id
            JOIN memory_sources w ON w.item_id=i.id AND w.source_kind='work' AND w.work_id=$1
            WHERE i.owner_agent_id=$2 AND s.source_kind='messenger_room' AND s.source_ref=$3
            AND i.metadata#>>'{atomic_fact,value}'='cyan' AND s.metadata->>'message_count'='2'",
        )
        .bind(work)
        .bind(agent)
        .bind(format!("room:archive-{room}"))
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(facts, if revoke { 0 } else { 1 });
        let sent:i64=sqlx::query_scalar("SELECT count(*) FROM messenger_messages
            WHERE messenger_room_id=$1 AND metadata->>'work_id'=$2 AND direction='outbound' AND status='accepted'
                AND sender_messenger_user_id=$3 AND messenger_user_id=$4 AND text=$5")
            .bind(room).bind(work.to_string()).bind(assistant).bind(sender).bind(ANSWER_BODY).fetch_one(pool).await.unwrap();
        assert_eq!(sent, if revoke { 0 } else { 1 });
        let progress:i64=sqlx::query_scalar("SELECT count(*) FROM messenger_messages
            WHERE messenger_room_id=$1 AND metadata->>'work_id'=$2 AND direction='outbound' AND status='accepted'
                AND sender_messenger_user_id=$3 AND messenger_user_id=$4 AND text=$5")
            .bind(room).bind(work.to_string()).bind(assistant).bind(sender).bind(PROGRESS).fetch_one(pool).await.unwrap();
        assert_eq!(progress, if revoke { 0 } else { 1 });
        let classified: i64 = sqlx::query_scalar("SELECT count(*) FROM messenger_messages
            WHERE messenger_room_id=$1 AND metadata->>'work_id'=$2 AND direction='outbound'
            AND topic_id=$3 AND NOT topic_overridden")
            .bind(room).bind(work.to_string()).bind(topic).fetch_one(pool).await.unwrap();
        assert_eq!(classified, if revoke { 0 } else { 2 });
        if revoke {
            sqlx::query(
                "INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'owner')",
            )
            .bind(room)
            .bind(sender)
            .execute(pool)
            .await
            .unwrap();
        } else {
            let mut tx = pool.begin().await.unwrap();
            let target = crate::app::messenger::native_input::lock_target(&mut tx, room, owner)
                .await
                .unwrap()
                .unwrap();
            let attempt = attempts(pool, work).await.last().unwrap().id;
            use crate::app::messenger::native_history::delivery::delivered;
            assert!(
                delivered(&mut tx, &target, work, attempt, ANSWER_BODY)
                    .await
                    .unwrap()
            );
            assert!(
                delivered(&mut tx, &target, work, attempt, PROGRESS)
                    .await
                    .unwrap()
            );
            assert!(
                !delivered(&mut tx, &target, work, attempt, "A different final result.")
                    .await
                    .unwrap()
            );
            Box::pin(contact_summary(&mut tx,agent,owner,connection,room)).await.unwrap();
            tx.rollback().await.unwrap();
        }
    }
    Box::pin(console_status(pool, base, token, agent, key)).await;
    Box::pin(mail_reads(pool, base, token, agent, key, attachment)).await;
}

async fn contact_summary(
    tx: &mut sqlx::Transaction<'_,sqlx::Postgres>,
    agent:i32, owner:i32, connection:i32, room:Uuid,
) -> Result<(),Box<dyn std::error::Error>> {
    use crate::app::{orchestration::work::inference::tool_effects::room_access,
        messenger::native_history::summary::load,memory::acquisition::summary::apply};
    let contact=Uuid::new_v4();
    let other=Uuid::new_v4();
    for id in [contact,other] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,
            source_managed,managed_source_kind,managed_source_ref,read_only)
            VALUES($1,$2,$1::uuid::text,repeat('a',64),true,'messenger_contact',$1::uuid::text,true)")
            .bind(id).bind(agent).execute(&mut **tx).await?;
    }
    let work=Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,contact_memory_item_id)
        VALUES($1,'Synthetic summary',$2,$3,false,0,$4)")
        .bind(work).bind(agent).bind(owner).bind(contact).execute(&mut **tx).await?;
    assert!(room_access(tx,work,agent,owner,connection,true).await.is_err());
    sqlx::query("INSERT INTO public.memory_contact_identities
        (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
        VALUES(gen_random_uuid(),$1,$2,'galaris_user','galaris',$3,$4)")
        .bind(agent).bind(contact).bind(owner.to_string()).bind(owner).execute(&mut **tx).await?;
    assert!(room_access(tx,work,agent,owner,connection,false).await.is_err());
    let bound=room_access(tx,work,agent,owner,connection,true).await?;
    assert_eq!(bound,Some(contact));
    let reader=(owner,connection,bound);
    let args=json!({"room_id":format!("archive-{room}")});
    let source=load(tx,agent,reader,work,args.clone(),false).await?;
    let mut facts = vec![json!({"predicate":"preferred_colour","value":"cyan"})];
    facts.push(json!({"predicate":"unknown_document","value":{"ref":format!("document://{}",Uuid::new_v4())}}));
    facts.push(json!({"predicate":"unknown_contact","subject_ref":format!("memory://{}",Uuid::new_v4()),"value":true}));
    facts.push(json!({"predicate":"invalid","value":null}));
    for index in 0..12 {
        facts.push(json!({"predicate":format!("{}_{index}", "p".repeat(501)),
            "value":format!("{}\n<end>", "ä".repeat(501)),"unit":"m".repeat(33)}));
    }
    let result = apply(
        tx,
        agent,
        work,
        &source,
        false,
        owner,
        &json!({"facts":facts}),
    )
    .await?;
    assert_eq!(result["memory_ids"].as_array().unwrap().len(), 13);
    for index in [1, 2] {
        assert_eq!(
            result["facts"][index]["rejection_reason"],
            "unavailable_reference"
        );
    }
    assert_eq!(result["facts"][3]["rejection_reason"], "invalid_fact");
    let last: Uuid = serde_json::from_value(result["memory_ids"][12].clone())?;
    let (title, fact, html): (String, Value, String) = sqlx::query_as(
        "SELECT title, metadata->'atomic_fact', content FROM public.memory_items WHERE id=$1",
    )
    .bind(last)
    .fetch_one(&mut **tx)
    .await?;
    assert_eq!(title.chars().count(), 500);
    assert_eq!(fact["predicate"], facts[15]["predicate"]);
    assert_eq!(fact["value"], facts[15]["value"]);
    assert_eq!(fact["unit"], facts[15]["unit"]);
    assert!(html.contains("&lt;end&gt;"));
    let item:Uuid=serde_json::from_value(result["memory_id"].clone())?;
    let linked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.memory_contact_items c
        JOIN public.memory_sources s ON s.item_id=c.item_id AND s.work_id=$3
        WHERE c.item_id=$1 AND c.contact_item_id=$2 AND c.owner_agent_id=$4)")
        .bind(item).bind(contact).bind(work).bind(agent).fetch_one(&mut **tx).await?;
    assert!(linked);
    sqlx::query("UPDATE public.messenger_messages SET contact_memory_item_id=$2 WHERE messenger_room_id=$1 AND direction='inbound'")
        .bind(room).bind(other).execute(&mut **tx).await?;
    assert!(load(tx,agent,reader,work,args,false).await.is_err());
    sqlx::query("UPDATE public.memory_contact_identities SET contact_item_id=$2 WHERE contact_item_id=$1")
        .bind(contact).bind(other).execute(&mut **tx).await?;
    assert!(room_access(tx,work,agent,owner,connection,true).await.is_err());
    Ok(())
}

const CONSOLE_STATUS: &str = "Check the configured synthetic console";
async fn console_status(pool: &PgPool, base: &str, token: &str, agent: i32, key: &Encryption) {
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let fixture = crate::app::console::fixture::Fixture::open(pool, key, agent)
        .await
        .unwrap();
    for revoke in [false, true] {
        let created=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json")
            .header("X-Editorial-Profile-Version","1").json(&json!({"label":CONSOLE_STATUS,"agent_id":agent,
            "objective":format!("<p>{CONSOLE_STATUS}</p>"),"forced_route":"EXEC"})),StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        native_text::historical::forced(pool, work).await;
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        let (stream, _) = tokio::time::timeout(Duration::from_secs(15), fixture.server.accept())
            .await
            .unwrap()
            .unwrap();
        if revoke {
            tokio::time::timeout(
                Duration::from_secs(2),
                sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                    .bind(fixture.account)
                    .execute(pool),
            )
            .await
            .unwrap()
            .unwrap();
        }
        drop(stream);
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if matches!(
                    full["status"].as_str(),
                    Some("SUCCESS" | "ERROR" | "CANCELLED")
                ) {
                    assert_eq!(
                        full["status"],
                        if revoke { "ERROR" } else { "SUCCESS" },
                        "{full}"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(physical_calls(pool, work).await, if revoke { 1 } else { 2 });
    }
    fixture.close(pool).await.unwrap();
}

const MAIL_REQUEST: &str = "Check synthetic mailbox folders";
const MAIL_DETAIL: &str = "Retrieve the synthetic message with permission";
const MAIL_EDIT: &str = "Perform the synthetic mailbox operation";
async fn mail_reads(
    pool: &PgPool,
    base: &str,
    token: &str,
    agent: i32,
    key: &Encryption,
    attachment: Arc<Mutex<String>>,
) {
    use crate::bridge::mail::agent::{fixture, serve_mail};
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let (edit_port, edit_server) = crate::bridge::mail::agent::serve_edits().await;
    for (objective, revoke) in [
        (
            "Perform the synthetic mailbox operation mail_set_flags",
            false,
        ),
        ("Perform the synthetic mailbox operation mail_move", false),
        ("Perform the synthetic mailbox operation mail_trash", false),
        ("Perform the synthetic mailbox operation mail_send", false),
        (MAIL_REQUEST, true),
        (MAIL_REQUEST, false),
        (MAIL_DETAIL, false),
    ] {
        let detail = objective == MAIL_DETAIL;
        let edit = objective.starts_with(MAIL_EDIT);
        let ask_move = edit && objective.ends_with("mail_move");
        let reading = if edit {
            None
        } else {
            Some(serve_mail(detail, detail).await)
        };
        let port = reading.as_ref().map_or(edit_port, |s| s.0);
        let smtp = if edit && objective.ends_with("mail_send") {
            Some(crate::bridge::mail::agent::serve_delivery(false).await)
        } else {
            None
        };
        let (_, service, account) = fixture::account(
            pool,
            key,
            agent,
            port,
            smtp.as_ref().map_or(1, |s| s.0),
            smtp.is_some(),
        )
        .await
        .unwrap();
        if edit {
            sqlx::query("UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='allowed_mailboxes'")
                .bind(account).bind(json!(["INBOX","Bin","Archive"]).to_string()).execute(pool).await.unwrap();
            if !ask_move {
                sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) VALUES($1,$2,true,'enabled')")
                    .bind(account).bind(objective.split_whitespace().last().unwrap()).execute(pool).await.unwrap();
            }
        }
        let created=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json")
            .header("X-Editorial-Profile-Version","1").json(&json!({"label":objective,"agent_id":agent,
            "objective":format!("<p>{objective}</p>"),"forced_route":"EXEC"})),StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
        if smtp.is_some() {
            let mut tx = pool.begin().await.unwrap();
            let (item, _) = crate::app::document::work_files::data::create(
                &mut tx,
                agent,
                work,
                Uuid::new_v4(),
                json!({"path":"data://","content":"{\"answer\":42}","name":"Rapport été"}),
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
            *attachment.lock().unwrap() = item["uri"].as_str().unwrap().to_string();
        }
        native_text::historical::forced(pool, work).await;
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        let server = if let Some((_, server, paused, resume)) = reading {
            tokio::time::timeout(Duration::from_secs(20), paused)
                .await
                .unwrap()
                .unwrap();
            if revoke {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                        .bind(account)
                        .execute(pool),
                )
                .await
                .unwrap()
                .unwrap();
            }
            resume.send(()).unwrap();
            Some(server)
        } else {
            None
        };
        if detail || ask_move {
            let approvals = base.replace("/work", "/services/action-authorizations");
            let id = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let list = response(
                        client
                            .get(format!("{approvals}?agent_id={agent}&status=pending"))
                            .bearer_auth(token),
                        StatusCode::OK,
                    )
                    .await;
                    if let Some(id) = list["items"][0]["id"].as_str() {
                        break id.to_owned();
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("Missing Mail authorization");
            if detail {
                let unread:bool=sqlx::query_scalar("SELECT authorized_at IS NULL AND read_at IS NULL FROM mail_inbound_receipts WHERE connection_id=$1").bind(account).fetch_one(pool).await.unwrap();
                assert!(unread);
            }
            assert_eq!(physical_calls(pool, work).await, if detail { 2 } else { 1 });
            let reply = response(
                client
                    .post(format!("{approvals}/{id}/answer"))
                    .bearer_auth(token)
                    .json(&json!({"approved":true,"remember":false})),
                StatusCode::OK,
            )
            .await;
            assert_eq!(reply["accepted"], true, "{reply}");
        }
        if let Some(server) = server {
            server.await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if matches!(
                    full["status"].as_str(),
                    Some("SUCCESS" | "ERROR" | "CANCELLED")
                ) {
                    assert_eq!(
                        full["status"],
                        if revoke { "ERROR" } else { "SUCCESS" },
                        "{full}"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            physical_calls(pool, work).await,
            if revoke {
                1
            } else if detail {
                5
            } else if smtp.is_some() {
                // Refused selector, corrected send, exact replay, final answer.
                4
            } else {
                2
            }
        );
        if let Some((_, sender, submitted)) = smtp {
            sender.await.unwrap();
            let deliveries: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM mail_outbound_deliveries WHERE connection_id=$1"
            ).bind(account).fetch_one(pool).await.unwrap();
            assert_eq!(deliveries, 1);
            let mime:Vec<u8>=sqlx::query_scalar("DELETE FROM mail_outbound_deliveries WHERE connection_id=$1 AND status='sent' AND authorization_id IS NULL RETURNING raw_message")
                .bind(account).fetch_one(pool).await.unwrap();
            assert_eq!(submitted.await.unwrap(), mime);
            use mail_parser::MimeHeaders;
            let parsed = mail_parser::MessageParser::default()
                .parse(mime.as_slice())
                .unwrap();
            assert_eq!(parsed.attachment_count(), 1);
            let attached = parsed.attachment(0).unwrap();
            assert_eq!(attached.attachment_name(), Some("Rapport été.json"));
            assert_eq!(
                serde_json::from_slice::<Value>(attached.contents()).unwrap(),
                json!({"answer":42})
            );
        }
        if detail {
            let body:String=sqlx::query_scalar("DELETE FROM mail_inbound_receipts WHERE connection_id=$1 AND status='authorized' AND read_at IS NOT NULL RETURNING content->>'body'").bind(account).fetch_one(pool).await.unwrap();
            assert_eq!(body, "hello");
            let actions=sqlx::query("DELETE FROM service_action_authorizations WHERE connection_id=$1 AND capability_name='mail_process' AND status='completed'").bind(account).execute(pool).await.unwrap();
            assert_eq!(actions.rows_affected(), 1);
        }
        if edit {
            let actions=sqlx::query("DELETE FROM service_action_authorizations WHERE connection_id=$1 AND capability_name='mail_move' AND status='completed'").bind(account).execute(pool).await.unwrap();
            assert_eq!(actions.rows_affected(), u64::from(ask_move));
            sqlx::query("DELETE FROM connection_function_state WHERE connection_id=$1")
                .bind(account)
                .execute(pool)
                .await
                .unwrap();
        }
        fixture::cleanup(pool, service, account).await.unwrap();
    }
    edit_server.await.unwrap();
}

pub(super) async fn serve(
    State((provider, room, attachment)): State<(Arc<Provider>, Uuid, Arc<Mutex<String>>)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let messages = request["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let tools = request["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|t| t["function"]["name"] == "memory_summarize")
    });
    let proposal = |id: &str, name: &str, args: Value| {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == name),
            "{name}"
        );
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
            "tool_calls",
        )
    };
    let outgoing = json!({"to":["owner@example.test"],"bcc":["blind@example.test"],"subject":"Synthetic delivery","body":"Sent with permission","idempotency_key":"work.delivery","attachment_uris":[attachment.lock().unwrap().clone()]});
    let (delta, reason) = if tools
        && last["role"] == "user"
        && request.to_string().contains(CONSOLE_STATUS)
    {
        proposal("probe", "console_status", json!({}))
    } else if tools
        && last["role"] == "user"
        && request
            .to_string()
            .contains(&format!("{MAIL_EDIT} mail_send"))
    {
        let mut missing = outgoing;
        missing["service_code"] = json!("unconfigured-mail-account");
        proposal("bad_account", "mail_send", missing)
    } else if tools && last["tool_call_id"] == "bad_account" {
        let refusal = last["content"].as_str().unwrap();
        assert!(refusal.contains("mail_connection_status"), "{refusal}");
        assert!(!refusal.contains("unconfigured-mail-account"));
        proposal("send", "mail_send", outgoing)
    } else if tools && last["role"] == "user" && request.to_string().contains(MAIL_EDIT) {
        let reference = "m1_eyJtYWlsYm94IjoiSU5CT1giLCJ1aWRfdmFsaWRpdHkiOjcwMSwidWlkIjoyM30";
        if request
            .to_string()
            .contains(&format!("{MAIL_EDIT} mail_set_flags"))
        {
            proposal(
                "flags",
                "mail_set_flags",
                json!({"message_ref":reference,"seen":true,"flagged":false}),
            )
        } else if request
            .to_string()
            .contains(&format!("{MAIL_EDIT} mail_move"))
        {
            proposal(
                "move",
                "mail_move",
                json!({"message_ref":reference,"mailbox":"Archive"}),
            )
        } else {
            proposal("trash", "mail_trash", json!({"message_ref":reference}))
        }
    } else if tools && last["role"] == "user" && request.to_string().contains(MAIL_DETAIL) {
        proposal(
            "headers",
            "mail_search",
            json!({"subject":"Test","since":"2025-02-01","unread":true,"limit":1}),
        )
    } else if tools && last["role"] == "user" && request.to_string().contains(MAIL_REQUEST) {
        proposal("mail", "mail_list_mailboxes", json!({}))
    } else if tools && last["tool_call_id"] == "mail" {
        let folders: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        assert_eq!(folders.as_array().unwrap().len(), 1);
        assert_eq!(folders[0]["name"], "INBOX");
        (json!({"role":"assistant","content":ANSWER}), "stop")
    } else if tools && last["role"] == "user" {
        proposal("rooms", "messenger_list_rooms", json!({}))
    } else if tools && last["tool_call_id"] == "progress" {
        assert_eq!(last["content"], "Message sent.");
        let recent = messages
            .iter()
            .find(|m| m["tool_call_id"] == "recent")
            .unwrap();
        let page: Value = serde_json::from_str(recent["content"].as_str().unwrap()).unwrap();
        proposal(
            "receipt",
            "messenger_send_message_to_user",
            json!({"user":page["messages"][0]["sender"]["external_id"],"service_code":"chat","channel":"internal","message":ANSWER_BODY}),
        )
    } else if tools && last["tool_call_id"] == "receipt" {
        assert_eq!(last["content"], "Message sent.");
        (json!({"role":"assistant","content":ANSWER}), "stop")
    } else if tools {
        assert_eq!(last["role"], "tool");
        let value: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        match last["tool_call_id"].as_str().unwrap() {
            "probe" => {
                assert_eq!(value["authenticated"], false);
                assert!(!value.to_string().contains("synthetic-key"));
                (json!({"role":"assistant","content":ANSWER}), "stop")
            }
            "send" => {
                assert_eq!(value["status"], "sent", "{value}");
                proposal("same_delivery", "mail_send", outgoing)
            }
            "same_delivery" => {
                let first = messages
                    .iter()
                    .find(|m| m["tool_call_id"] == "send")
                    .unwrap();
                let receipt: Value =
                    serde_json::from_str(first["content"].as_str().unwrap()).unwrap();
                assert_eq!(value["delivery_id"], receipt["delivery_id"]);
                assert_eq!(value["status"], "sent");
                (json!({"role":"assistant","content":ANSWER}), "stop")
            }
            "flags" | "move" | "trash" => {
                assert_eq!(
                    value["state"],
                    if last["tool_call_id"] == "flags" {
                        "flags-updated"
                    } else {
                        "moved"
                    },
                    "{value}"
                );
                (json!({"role":"assistant","content":ANSWER}), "stop")
            }
            "headers" => proposal(
                "consent",
                "mail_process",
                json!({"message_ref":value["messages"][0]["ref"]}),
            ),
            "consent" | "first_page" => {
                let headers = messages
                    .iter()
                    .find(|m| m["tool_call_id"] == "headers")
                    .unwrap();
                let page: Value =
                    serde_json::from_str(headers["content"].as_str().unwrap()).unwrap();
                let reference = &page["messages"][0]["ref"];
                let (id, offset) = if last["tool_call_id"] == "consent" {
                    assert_eq!(value["status"], "authorized", "{value}");
                    ("first_page", 0)
                } else {
                    assert_eq!(value["body"], "hello");
                    assert_eq!(value["attachments"][0]["size"], 2);
                    ("tail_page", 6)
                };
                proposal(
                    id,
                    "mail_get",
                    json!({"message_ref":reference,"body_offset":offset,"body_limit":5}),
                )
            }
            "tail_page" => {
                assert_eq!(value["body"], "world");
                (json!({"role":"assistant","content":ANSWER}), "stop")
            }
            "rooms" => {
                assert_eq!(value["count"], 1);
                assert_eq!(value["rooms"][0]["id"], json!(room));
                proposal(
                    "recent",
                    "messenger_room_history",
                    json!({"room_id":room,"limit":1}),
                )
            }
            "recent" => {
                assert_eq!(
                    value["messages"][0]["text"],
                    "Retain my preference for cyan."
                );
                assert_eq!(value["page"]["has_more"], true);
                proposal(
                    "older",
                    "messenger_room_history",
                    json!({"room_id":value["external_room_id"],"cursor":value["page"]["next_cursor"],"limit":1}),
                )
            }
            "older" => {
                assert_eq!(value["messages"][0]["text"], "Which colour?");
                assert_eq!(value["page"]["has_more"], false);
                proposal(
                    "retain",
                    "memory_summarize",
                    json!({"room_id":format!("archive-{room}")}),
                )
            }
            "retain" => {
                assert_eq!(value["status"], "stored");
                assert_eq!(value["work_associated"], true);
                proposal(
                    "progress",
                    "messenger_room_send_message",
                    json!({"room_id":room,"message":PROGRESS}),
                )
            }
            _ => panic!("Unexpected receipt"),
        }
    } else {
        assert!(
            request
                .to_string()
                .contains("Retain my preference for cyan.")
        );
        provider.started.add_permits(1);
        provider.release.acquire().await.unwrap().forget();
        (
            json!({"role":"assistant","content":json!({"facts":[{"predicate":"preferred_colour","value":"cyan"}]}).to_string()}),
            "stop",
        )
    };
    let chunk = json!({"id":"summary","object":"chat.completion.chunk","created":1,"model":STANDARD,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"summary","object":"chat.completion.chunk","created":1,"model":STANDARD,"choices":[{"index":0,"delta":{},"finish_reason":reason}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
