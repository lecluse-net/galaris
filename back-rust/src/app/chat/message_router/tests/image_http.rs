use std::time::Duration;

use crate::app::messenger::native_resources::image_fixture::{PNG, publish_image};

use super::*;

const QUESTION: &str = "Describe the synthetic image in one sentence.";
const ANSWER: &str = "It is a synthetic pixel.";
const FRAGMENT: &str = "Partial image analysis should remain private.";

#[derive(Default)]
struct Provider {
    seen: Mutex<Vec<Value>>,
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
        provider.release.notified().await;
        yield Ok::<_, Infallible>(final_answer);
    });
    ([("content-type", "text/event-stream")], wire).into_response()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the synthetic image mount"]
async fn postgres_chat_published_image_transmits_only_after_a_current_authorized_claim() {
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
    let router = routes()
        .merge(crate::app::chat::history_router::routes())
        .merge(crate::app::chat::activity_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let client_message_id = Uuid::new_v4();
    let draft_url = format!("{web}/api/chat/rooms/{room}/draft");
    let resources = json!([{"uri": &uri, "name": "Synthetic image"}]);
    let snapshot = json!({"expected_revision":0,"mutation_key":Uuid::new_v4(),"content":{
        "client_message_id":client_message_id,"text":QUESTION,"resources":resources
    }});
    let saved = draft_http::request(client, &draft_url, &bearer, Some(&snapshot)).await;
    assert_eq!(saved.0, StatusCode::OK, "{:?}", saved.1);
    assert_eq!(saved.1["content"]["resources"], resources);
    assert_eq!(draft_http::request(client, &draft_url, &bearer, None).await, saved);
    let first = json!({"client_message_id":client_message_id,"text":QUESTION,"resource_uris":[&uri],
        "draft_revision": saved.1["revision"], "draft_file_keys":[]});
    assert_eq!(
        send(client, &url, Some(&restricted), &first).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(draft_http::request(client, &draft_url, &bearer, None).await, saved);
    let (status, receipt) = send(client, &url, Some(&bearer), &first).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    assert_eq!(receipt["resource_uris"], json!([&uri]));
    assert_eq!(
        send(client, &url, Some(&bearer), &first).await,
        (status, receipt)
    );
    assert_eq!(
        draft_http::request(client, &draft_url, &bearer, None).await,
        (StatusCode::OK, json!({"revision": 2, "content": null}))
    );
    let (current_round, active) = queued(&pool, room).await;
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
        StatusCode::CONFLICT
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
    let cancel_first = CancellationToken::new();
    let first_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        cancel_first.clone(),
    ));
    wait_fragment(&pool, active).await;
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
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM llm_calls WHERE conversation_round_id=$1"
        )
        .bind(denied_round)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    let file_id = Uuid::parse_str(uri.rsplit_once('/').unwrap().1).unwrap();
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
    assert_eq!(result["messages"], json!([]));
    assert_eq!(result["result"], "");
    assert_eq!(probe.seen.lock().unwrap().len(), 2);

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
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let journalled: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.llm_call_events WHERE inference_id=$1
                 AND payload#>>'{message,content}'=$2)",
            )
            .bind(inference)
            .bind(FRAGMENT)
            .fetch_one(pool)
            .await
            .unwrap();
            if journalled {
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
