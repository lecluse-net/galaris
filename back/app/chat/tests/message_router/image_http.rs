#[path = "image_http/pdf.rs"]
mod pdf;
#[path = "image_http/private_files.rs"]
mod private_files;
#[path = "image_http/shared.rs"]
mod shared;
#[path = "image_http/live.rs"]
mod live;

use std::time::Duration;

use crate::app::messenger::native_resources::image_fixture::{PNG, publish_image, store_image};

use super::*;

const QUESTION: &str = "Describe the synthetic image in one sentence.";
const ANSWER: &str = "It is a synthetic pixel.";
const FRAGMENT: &str = "Partial image analysis should remain private.";

#[derive(Default)]
struct Provider {
    seen: Mutex<Vec<Value>>,
    preview_sent: Notify,
    release: Notify,
}

async fn capture(State(provider): State<Arc<Provider>>, Json(input): Json<Value>) -> Response {
    provider.seen.lock().unwrap().push(input);
    let message = json!({"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":ANSWER,"annotations":[]}]});
    let events = [
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"message","id":"msg_synthetic","role":"assistant","content":[]}}),
        json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":FRAGMENT}),
        json!({"type":"response.output_item.done","output_index":0,"item":message}),
        json!({"type":"response.completed","response":{
            "id":"resp_synthetic","object":"response","model":"gpt-4o","status":"completed",
            "output":[message],"usage":{"input_tokens":8,"output_tokens":5,"total_tokens":13},
        }}),
    ];
    let encode = |events: &[Value]| -> String {
        events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect()
    };
    let (preview, final_answer) = (encode(&events[..2]), encode(&events[2..]));
    let wire = Body::from_stream(async_stream::stream! {
        yield Ok::<_, Infallible>(preview);
        provider.preview_sent.notify_waiters();
        provider.release.notified().await;
        yield Ok::<_, Infallible>(final_answer);
    });
    ([("content-type", "text/event-stream")], wire).into_response()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the synthetic image mount"]
async fn postgres_chat_published_image_transmits_only_after_a_current_authorized_claim() {
    crate::core::tls::install_default();
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let root =
        crate::core::storage::configured_image_root().expect("configured isolated image store");
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let room = Uuid::new_v4();
    let (owner, email) = new_user(&pool, &format!("image-{room}")).await;
    let provider_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", provider_listener.local_addr().unwrap());
    let (agent, connection, _, _) = create_room(&pool, room, owner, &upstream_url).await;
    // Use the native direct locator so the image crosses admission with its real Chat URI.
    let locator = format!("chat:direct:{agent}:{owner}:{room}");
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room)
        .bind(&locator)
        .execute(&pool)
        .await
        .unwrap();
    let (model_id, provider_id): (i32, i32) = sqlx::query_as(
        "UPDATE llms SET input_image=true,llm_name='gpt-4o' WHERE id=(SELECT p.text_low_llm_id
         FROM agents a JOIN llm_profiles p ON p.id=a.profile_id WHERE a.id=$1) RETURNING id,llm_provider_id",
    ).bind(agent).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE llm_providers SET catalog_code='openai-api',api_key=$2 WHERE id=$1")
        .bind(provider_id)
        .bind(encryption.encrypt("synthetic-image-model-secret"))
        .execute(&pool)
        .await
        .unwrap();
    let selected = named_role(&pool, owner, &format!("selected-{room}"), true).await;
    let text_only = named_role(&pool, owner, &format!("text-{room}"), false).await;
    let uri = publish_image(&pool, &root, room, owner, connection).await;
    assert!(uri.starts_with(&format!("chat://{locator}/")));
    {
        use crate::app::messenger::native_resources::published_attachment;
        // Check the published attachment grant independently of the file decoder.
        // Roll the test metadata back before exercising the image transport.
        let mut tx = pool.begin().await.unwrap();
        let id = Uuid::parse_str(uri.rsplit_once('/').unwrap().1).unwrap();
        assert!(
            published_attachment(&mut tx, agent, owner, &uri)
                .await
                .unwrap()
                .is_some_and(|(_, _, mime)| mime.starts_with("image/"))
        );
        sqlx::query("UPDATE messenger_files SET mime_type='application/pdf' WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE files SET media_type='application/pdf' WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            published_attachment(&mut tx, agent, owner, &uri)
                .await
                .unwrap()
                .unwrap()
                .0,
            id
        );
        sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM privileges WHERE code='FILE_ACCESS')")
            .bind(selected).execute(&mut *tx).await.unwrap();
        assert!(
            published_attachment(&mut tx, agent, owner, &uri)
                .await
                .unwrap()
                .is_none()
        );
        tx.rollback().await.unwrap();
    }
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(owner, &email, selected, &key);
    let restricted = token(owner, &email, text_only, &key);
    let probe = Arc::new(Provider::default());
    let provider_app = Router::new()
        .route("/v1/responses", post(capture))
        .with_state(probe.clone());
    let provider =
        tokio::spawn(async move { axum::serve(provider_listener, provider_app).await.unwrap() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{web}/api/chat/rooms/{room}/messages");
    let cancellation = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: cancellation.clone(),
    };
    let operator =
        crate::core::user::Actor::authenticate(&state, &axum::http::HeaderMap::new(), &bearer)
            .await
            .unwrap();
    let ctx = crate::app::chat::execution_port::execution::Context {
        pool: &pool,
        actor: &operator,
        key: None,
    };
    let router = routes()
        .merge(crate::app::chat::history_router::routes())
        .merge(crate::app::chat::activity_router::routes())
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let file_id = Uuid::parse_str(uri.rsplit_once('/').unwrap().1).unwrap();
    let download = format!("{web}/api/chat/rooms/{room}/files/{file_id}");
    let rename = |name: &str| {
        client
            .patch(&download)
            .bearer_auth(&restricted)
            .json(&json!({"name":name}))
    };
    assert_eq!(
        rename("../escape").send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let renamed: Value = rename("  cafe\u{301}.png  ")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        renamed,
        json!({"id":file_id,"room_id":room,"connection_id":connection,
        "name":"café.png","mime_type":"image/png","kind":"image","size_bytes":null})
    );
    let image = client
        .get(&download)
        .bearer_auth(&restricted)
        .send()
        .await
        .unwrap();
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(image.headers()["content-type"], "image/png");
    assert!(
        image.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .contains("caf%C3%A9.png")
    );
    let content = image.bytes().await.unwrap();
    assert_eq!(
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &content),
        PNG
    );
    let partial = client
        .get(&download)
        .bearer_auth(&restricted)
        .header("Range", "bytes=1-3")
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.bytes().await.unwrap().as_ref(), b"PNG");
    let wrong_room = format!("{web}/api/chat/rooms/{}/files/{file_id}", Uuid::new_v4());
    assert_eq!(
        client
            .get(wrong_room)
            .bearer_auth(&restricted)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let client_message_id = Uuid::new_v4();
    let draft_url = format!("{web}/api/chat/rooms/{room}/draft");
    let browser = draft_http::Fixture {
        endpoint: &url,
        owner,
        owner_email: &email,
        role: selected,
        auth_key: &key,
        legacy: &bearer,
        reader: &restricted,
        outsider: "",
        client_id: client_message_id,
        connection_id: connection,
    };
    private_files::exercise(&pool, client, &draft_url, &browser).await;
    let resources = json!([{"uri": &uri, "name": "Synthetic image"}]);
    let snapshot = json!({"expected_revision":0,"mutation_key":Uuid::new_v4(),"content":{
        "client_message_id":client_message_id,"text":QUESTION,"resources":resources
    }});
    let saved = draft_http::request(client, &draft_url, &bearer, Some(&snapshot)).await;
    assert_eq!(saved.0, StatusCode::OK, "{:?}", saved.1);
    assert_eq!(saved.1["content"]["resources"], resources);
    assert_eq!(
        draft_http::request(client, &draft_url, &bearer, None).await,
        saved
    );
    let first = json!({"client_message_id":client_message_id,"text":QUESTION,"resource_uris":[&uri],
        "draft_revision": saved.1["revision"], "draft_file_keys":[]});
    assert_eq!(
        send(client, &url, Some(&restricted), &first).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        draft_http::request(client, &draft_url, &bearer, None).await,
        saved
    );
    let (status, receipt) = send(client, &url, Some(&bearer), &first).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    assert_eq!(receipt["resource_uris"], json!([&uri]));
    let first_input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    check_preview(client, &url, first_input, &uri, &bearer, true).await;
    check_preview(client, &url, first_input, &uri, &restricted, false).await;
    assert_eq!(
        send(client, &url, Some(&bearer), &first).await,
        (status, receipt)
    );
    assert_eq!(
        draft_http::request(client, &draft_url, &bearer, None).await,
        (StatusCode::OK, json!({"revision": 2, "content": null}))
    );
    let (current_round, original) = queued(&pool, room).await;
    let control = format!("{web}/api/chat/rooms/{room}/activity/{current_round}/control");
    assert_eq!(
        send(
            client,
            &control,
            Some(&bearer),
            &json!({"action":"pause","expected_attempt":1})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            client,
            &control,
            Some(&restricted),
            &json!({"action":"resume","expected_attempt":1})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (status, resumed) = send(
        client,
        &control,
        Some(&bearer),
        &json!({"action":"resume","expected_attempt":1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    let active = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM conversation_round_attempts WHERE round_id=$1 AND attempt_number=2",
    )
    .bind(current_round)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(original, active);
    let cancel_first = CancellationToken::new();
    let first_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        cancel_first.clone(),
    ));
    wait_fragment(&pool, active).await;
    use crate::app::chat::execution_port::approval_checks::snapshot as execution_snapshot;
    let draft = Box::pin(execution_snapshot(&ctx, active)).await;
    assert_eq!(draft["blocks"], json!([]));
    assert!(draft.get("latest").is_none());
    for role_bearer in [&bearer, &restricted] {
        let response: Value = client
            .get(format!("{web}/api/chat/rooms/{room}/activity"))
            .bearer_auth(role_bearer)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!response.to_string().contains(FRAGMENT));
    }
    probe.release.notify_one();
    wait_round(&pool, current_round, "SUCCEEDED").await;
    let published = Box::pin(execution_snapshot(&ctx, active)).await;
    assert_eq!(published["latest"]["result"]["parts"][0]["text"], ANSWER);
    assert_eq!(published["blocks"], json!([]));
    cancel_first.cancel();
    first_worker.await.unwrap();
    let sent = probe.seen.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    let encoded = format!("data:image/png;base64,{PNG}");
    assert!(sent[0]["input"].to_string().contains(&encoded));
    assert!(sent[0]["input"].to_string().contains(QUESTION));
    assert!(sent[0]["input"].to_string().contains(&uri));
    let history: Value = client
        .get(&url)
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(history["items"].to_string().contains(ANSWER));
    assert!(history["items"].to_string().contains("café.png"));
    let durable: (Value, Value, Value, i64) = sqlx::query_as(
        "SELECT i.request,i.authority,a.result,(SELECT count(*) FROM llm_calls
         WHERE conversation_round_id=$2 AND llm_id=$3) FROM llm_inferences i
         JOIN llm_inference_attempts a ON a.inference_id=i.id WHERE i.id=$1",
    )
    .bind(active)
    .bind(current_round)
    .bind(model_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(durable.3, 1);
    assert!(durable.0.get("prompt").is_none());
    let full = crate::app::inference::store::hydrate_input(active, durable.0.clone())
        .await
        .unwrap();
    assert!(!full.to_string().contains(PNG));
    assert_eq!(durable.1["conversation_image"]["uri"], uri);
    for data in [durable.0, durable.1, durable.2] {
        assert!(!data.to_string().contains(PNG));
    }

    let second = json!({"client_message_id":Uuid::new_v4(),"text":"Describe it again","resource_uris":[&uri]});
    let (status, receipt) = send(client, &url, Some(&bearer), &second).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let (denied_round, _) = queued(&pool, room).await;
    sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1")
        .bind(&uri)
        .execute(&pool)
        .await
        .unwrap();
    let second_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        cancellation.clone(),
    ));
    wait_round(&pool, denied_round, "ERROR_RESOLVED").await;
    assert_eq!(probe.seen.lock().unwrap().len(), 1);
    assert_eq!(
        client
            .get(&download)
            .bearer_auth(&restricted)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rename("new.png").send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM llm_calls WHERE conversation_round_id=$1"
        )
        .bind(denied_round)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(&uri)
        .bind(file_id)
        .execute(&pool)
        .await
        .unwrap();
    let during = json!({"client_message_id":Uuid::new_v4(),"resource_uris":[&uri]});
    let (status, receipt) = send(client, &url, Some(&bearer), &during).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let inbound: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    let (revoked_round, revoked_attempt): (Uuid, Uuid) = sqlx::query_as(
        "SELECT a.round_id,a.id FROM public.conversation_round_attempts a
         JOIN public.conversation_round_messages l ON l.round_id=a.round_id
         WHERE l.message_id=$1 AND l.role='input'",
    )
    .bind(inbound)
    .fetch_one(&pool)
    .await
    .unwrap();
    wait_fragment(&pool, revoked_attempt).await;
    sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1")
        .bind(&uri)
        .execute(&pool)
        .await
        .unwrap();
    probe.release.notify_one();
    wait_round(&pool, revoked_round, "ERROR_RESOLVED").await;
    let (result, delivered): (Value, bool) = sqlx::query_as(
        "SELECT r.execution_result, EXISTS(SELECT FROM public.conversation_round_messages l
         WHERE l.round_id=r.id AND l.role='output') FROM public.conversation_rounds r WHERE r.id=$1",
    ).bind(revoked_round).fetch_one(&pool).await.unwrap();
    assert!(!delivered);
    assert_eq!(result["success"], false);
    assert!(!result.to_string().contains(FRAGMENT));
    use crate::app::chat::execution_port::execution::{get, wire};
    let read = wire::Get::try_from(json!({"version":1,"type":"get","request_id":Uuid::new_v4(),
        "execution_id":revoked_attempt}))
    .unwrap();
    assert_eq!(
        Box::pin(get(&ctx, read)).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
    assert_eq!(probe.seen.lock().unwrap().len(), 2);

    // A Document image has its own parent and privilege. A Chat file grant
    // cannot substitute for either, even for the same human in this room.
    let mut tx = pool.begin().await.unwrap();
    let file = Uuid::new_v4();
    let document = Uuid::new_v4();
    store_image(&mut tx, &root, file).await;
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
             resource_id,content_hash,media_type,content,metadata)
         SELECT $1,config.id,'document','Synthetic illustrated note',$2,'native',
             $1::uuid::text,repeat('0',64),'text/html','',
             jsonb_build_object('document_attachments',jsonb_build_array(jsonb_build_object(
                'id',f.id,'name',f.name,'media_type',f.media_type,'size_bytes',f.size_bytes,'created_at',now())))
         FROM config, public.files f WHERE f.id=$3",
    ).bind(document).bind(owner).bind(file).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO public.document_attachments(id,document_id) VALUES($1,$2)")
        .bind(file)
        .bind(document)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'",
    )
    .bind(text_only)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let source = format!("document://{document}/attachments/{file}");
    let mut request =
        json!({"client_message_id":Uuid::new_v4(),"text":QUESTION,"resource_uris":[&source]});
    // The human owns the document but their receiving Agent cannot read it.
    assert_eq!(
        send(client, &url, Some(&restricted), &request).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE public.documents SET owner_user_id=NULL,owner_agent_id=$2 WHERE id=$1")
        .bind(document)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(client, &url, Some(&bearer), &request).await.0,
        StatusCode::FORBIDDEN
    );
    for (expected, remove) in [("SUCCEEDED", false), ("ERROR_RESOLVED", true)] {
        request["client_message_id"] = json!(Uuid::new_v4());
        let (status, receipt) = send(client, &url, Some(&restricted), &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        assert_eq!(receipt["resource_uris"], json!([&source]));
        let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        check_preview(client, &url, input, &source, &restricted, true).await;
        check_preview(client, &url, input, &source, &bearer, false).await;
        let (round, attempt): (Uuid, Uuid) = sqlx::query_as(
            "SELECT a.round_id,a.id FROM public.conversation_round_attempts a
             JOIN public.conversation_round_messages l ON l.round_id=a.round_id
             WHERE l.message_id=$1 AND l.role='input'",
        )
        .bind(input)
        .fetch_one(&pool)
        .await
        .unwrap();
        wait_fragment(&pool, attempt).await;
        {
            let calls = probe.seen.lock().unwrap();
            let input = calls.last().unwrap()["input"].to_string();
            assert!(input.contains(&source) && input.contains(&encoded));
        }
        if remove {
            sqlx::query("UPDATE public.document_attachments SET active=false WHERE id=$1")
                .bind(file)
                .execute(&pool)
                .await
                .unwrap();
            check_preview(client, &url, input, &source, &restricted, false).await;
        }
        probe.release.notify_one();
        wait_round(&pool, round, expected).await;
        let delivered: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.conversation_round_messages
            WHERE round_id=$1 AND role='output')",
        )
        .bind(round)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(delivered, !remove);
    }
    request["client_message_id"] = json!(Uuid::new_v4());
    assert_eq!(
        send(client, &url, Some(&restricted), &request).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(probe.seen.lock().unwrap().len(), 4);
    use private_files::Selection;
    for selection in [
        Selection::Explicit,
        Selection::Snapshot,
        Selection::KeyOnly,
        Selection::Concurrent,
        Selection::Subset,
    ] {
        private_files::publish(&pool, client, &draft_url, &browser, &probe, selection).await;
    }

    private_files::fallback(&pool, client, &draft_url, &browser, &probe, &ctx).await;
    Box::pin(shared::reattach(&pool, client, &web, &browser, agent)).await;

    // A human mentioning a URI in prose never turns it into an attachment.
    use crate::app::messenger::{native_input, native_resources::image_fixture::store_file};
    let managed = Uuid::new_v4();
    let reference = format!("file://{managed}");
    let note = Uuid::new_v4();
    let note_uri = format!("file://{note}");
    let mut tx = pool.begin().await.unwrap();
    store_image(&mut tx, &root, managed).await;
    store_file(&mut tx, &root, note, b"Sample note", "note.txt", "text/plain").await;
    for id in [managed, note] {
        sqlx::query("INSERT INTO file_owners(id,file_id,agent_id) VALUES(gen_random_uuid(),$1,$2)")
            .bind(id).bind(agent).execute(&mut *tx).await.unwrap();
    }
    let target = native_input::lock_target(&mut tx, room, owner).await.unwrap().unwrap();
    let mut messages = Vec::new();
    for references in [vec![], vec![reference.clone()]] {
        let input = native_input::TextInput {
            client_id: Uuid::new_v4(), text: &reference, format: None, expected_deep: None,
            reply: None, language: "en", resource_uris: &references, displayed_repository: None,
            project_task_id: None, context_hash: None, context_service: None,
        };
        messages.push(native_input::insert(&mut tx, &target, &input, None).await.unwrap().unwrap());
    }
    tx.commit().await.unwrap();
    check_preview(client, &url, messages[0], &reference, &bearer, false).await;
    check_preview(client, &url, messages[1], &reference, &bearer, true).await;
    // The agent may publish the same file in prose, including a bold Markdown link.
    let reply: Uuid = sqlx::query_scalar(
        "UPDATE messenger_messages SET text=$2 WHERE id IN
         (SELECT message_id FROM conversation_round_messages WHERE round_id=$1 AND role='output')
         RETURNING id",
    )
    .bind(current_round)
    .bind(format!("**[View]({reference})**"))
    .fetch_one(&pool)
    .await
    .unwrap();
    check_preview(client, &url, reply, &reference, &bearer, true).await;
    check_preview(client, &url, reply, &reference, &restricted, false).await;
    let list = format!("{url}/{reply}/previews");
    let read_note = || client.get(format!("{list}/content"))
        .bearer_auth(&bearer).query(&[("uri", &note_uri)]).send();
    assert_eq!(read_note().await.unwrap().status(), StatusCode::NOT_FOUND);
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(reply)
        .bind(format!("[Read]({note_uri})"))
        .execute(&pool).await.unwrap();
    let entries: Vec<Value> = client.get(&list).bearer_auth(&bearer)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(entries[0]["uri"], note_uri);
    assert_eq!(entries[0]["media_type"], "text/plain");
    let content = read_note().await.unwrap().error_for_status().unwrap();
    assert_eq!(content.text().await.unwrap(), "Sample note");
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(reply)
        .bind(format!("![Chart]({reference})\n\n**[Open chart]({reference})**"))
        .execute(&pool).await.unwrap();
    check_preview(client, &url, reply, &reference, &bearer, true).await;
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM privileges WHERE code='FILE_ACCESS')")
        .bind(selected).execute(&pool).await.unwrap();
    check_preview(client, &url, messages[1], &reference, &bearer, false).await;
    check_preview(client, &url, reply, &reference, &bearer, false).await;
    cancellation.cancel();
    second_worker.await.unwrap();
    server.abort();
    provider.abort();
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
}

async fn wait_fragment(pool: &PgPool, inference: Uuid) {
    let attempt: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM llm_inference_attempts a JOIN llm_inferences i ON i.id=a.inference_id
         WHERE i.id=$1 AND a.number=i.generation AND i.request ? 'run_file'",
    )
    .bind(inference)
    .fetch_one(pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frames = crate::app::inference::store::stream::read(inference, attempt, 0)
                .await
                .unwrap();
            if frames.iter().any(|frame| frame.message.content == FRAGMENT) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the pre-terminal fragment reached the private inference journal");
}

async fn named_role(pool: &PgPool, user: i32, name: &str, file_access: bool) -> i32 {
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,$3)")
        .bind(user)
        .bind(role)
        .bind(file_access)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges
         WHERE code IN ('CHAT_SEND','CHAT_ACCESS') OR ($2 AND code='FILE_ACCESS')",
    ).bind(role).bind(file_access).execute(pool).await.unwrap();
    role
}

async fn wait_round(pool: &PgPool, round: Uuid, expected: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (status, details): (String, Option<Value>) = sqlx::query_as(
                "SELECT status,execution_result FROM public.conversation_rounds WHERE id=$1",
            )
            .bind(round)
            .fetch_one(pool)
            .await
            .unwrap();
            if status == expected {
                return;
            }
            assert!(
                matches!(status.as_str(), "CLAIMED" | "RUNNING"),
                "{status}: {details:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native image round should settle");
}

async fn check_preview(
    client: &reqwest::Client,
    url: &str,
    message: Uuid,
    uri: &str,
    token: &str,
    visible: bool,
) {
    let list = format!("{url}/{message}/previews");
    let response = client.get(&list).bearer_auth(token).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let entries = response.json::<Vec<Value>>().await.unwrap();
    let download = |source: &str| {
        let mut endpoint = reqwest::Url::parse(&format!("{list}/content")).unwrap();
        endpoint.query_pairs_mut().append_pair("uri", source);
        client.get(endpoint).bearer_auth(token).send()
    };
    let bytes = download(uri).await.unwrap();
    if visible {
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["uri"], uri);
        assert_eq!(entries[0]["media_type"], "image/png");
        assert_eq!(entries[0]["download_available"], true);
        if uri.starts_with("chat://") {
            assert_eq!(entries[0]["title"], "café.png");
        } else if uri.starts_with("file://") {
            assert_eq!(entries[0]["title"], "synthetic.png");
        } else {
            assert_eq!(
                entries[0]["metadata"]["attachment_id"],
                uri.rsplit('/').next().unwrap()
            );
        }
        assert_eq!(bytes.status(), StatusCode::OK);
        assert_eq!(bytes.headers()["cache-control"], "private, no-store");
        assert_eq!(bytes.headers()["x-content-type-options"], "nosniff");
        assert_eq!(
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                bytes.bytes().await.unwrap()
            ),
            PNG
        );
        assert_eq!(
            download(&format!("{uri}/other")).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    } else {
        assert!(entries.is_empty());
        assert_eq!(bytes.status(), StatusCode::NOT_FOUND);
    }
}
