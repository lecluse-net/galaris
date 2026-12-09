use sqlx::PgPool;

use super::*;
use crate::app::{
    chat::deep_router,
    conversation::inference::{DeepClaim, authorize_deep},
    llm::store::{InferenceState, InferenceStore},
};

#[derive(sqlx::FromRow)]
struct Submission {
    id: Uuid,
    session_id: Uuid,
    state: String,
    redirect: Option<Uuid>,
    lease: Option<Uuid>,
    reply: Option<Uuid>,
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_deep_steer_promotes_acknowledged_replacement_before_fifo() {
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
        "rust_test",
    );
    let room = Uuid::new_v4();
    let unique = room.simple();
    let (owner, email) = new_user(&pool, &format!("deep-steer-{unique}")).await;
    let (agent, _, _, _) = create_room(&pool, room, owner, "http://fixture.invalid/v1").await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let model = seed_deep_model(&pool, agent, "http://fixture.invalid/v1", &encryption).await;
    sqlx::query(
        "UPDATE public.llm_providers p SET catalog_code='anthropic-api'
         FROM public.llms m WHERE m.id=$1 AND m.llm_provider_id=p.id",
    )
    .bind(model)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET agent_driver='claude_embedded' WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("deep-steer-{unique}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(owner, &email, role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let room_url = format!(
        "http://{}/api/chat/rooms/{room}",
        listener.local_addr().unwrap()
    );
    let messages = format!("{room_url}/messages");
    let deep = format!("{room_url}/deep");
    let server = routes().merge(deep_router::routes()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let store = InferenceStore::new(pool.clone());

    let original_text = "Synthetic original question";
    let ordinary_text = "Synthetic ordinary input queued before redirection";
    let replacement_text = "Synthetic replacement direction";
    let original_input = start(
        client,
        &messages,
        &bearer,
        &format!("@deep {original_text}"),
    )
    .await;
    let first = first_running(&pool, room).await;
    let first_lease = first.lease.unwrap();
    let active = store.claim(first_lease).await.unwrap().unwrap();
    let ordinary_input = start(client, &messages, &bearer, ordinary_text).await;
    let stale = json!({"client_message_id":Uuid::new_v4(),"text":"@steer Stale badge","expected_deep":false});
    let (status, stale_reply) = send(client, &messages, Some(&bearer), &stale).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stale_reply["detail"]["deep_enabled"], true);

    let stopped_input = start(
        client,
        &messages,
        &bearer,
        "@steer Explicitly cancelled ticket",
    )
    .await;
    let stopped = submission(&pool, stopped_input).await;
    for _ in 0..2 {
        assert_eq!(
            client
                .post(format!("{deep}/{}/stop", stopped.id))
                .bearer_auth(&bearer)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let body = json!({"client_message_id":Uuid::new_v4(),"text":format!("@steer {replacement_text}"),"expected_deep":true});
    let (status, receipt) = send(client, &messages, Some(&bearer), &body).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt:?}");
    let replacement_input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    let another_input = start(
        client,
        &messages,
        &bearer,
        "@steer Another stored direction",
    )
    .await;
    let toggle = json!({"client_message_id":Uuid::new_v4(),"text":"@deep","expected_deep":true});
    assert_eq!(
        send(client, &messages, Some(&bearer), &toggle).await.0,
        StatusCode::CREATED
    );
    let replay = send(client, &messages, Some(&bearer), &body).await;
    assert_eq!(replay.0, StatusCode::CREATED);
    assert_eq!(replay.1["id"], receipt["id"]);
    let replacement = submission(&pool, replacement_input).await;
    for entry in [&replacement, &submission(&pool, another_input).await] {
        assert_eq!(entry.session_id, first.session_id);
        assert_eq!(entry.redirect, Some(first.id));
        assert_eq!(entry.state, "queued");
        assert!(entry.lease.is_none());
    }
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    assert!(submission(&pool, replacement_input).await.lease.is_none());
    assert!(submission(&pool, ordinary_input).await.lease.is_none());

    // The real SDK handshake has its own integration test. Commit the
    // acknowledged terminal receipt here to exercise crash-safe projection.
    let original_request: InferenceRequest = serde_json::from_value(active.request).unwrap();
    let mut interrupted = AIResult::new(&original_request);
    interrupted.fail(InferenceError::Cancelled);
    interrupted
        .metadata
        .insert("native_deep_redirect".into(), json!(replacement.id));
    assert_eq!(
        store
            .finish(&active.lease, &interrupted, true)
            .await
            .unwrap(),
        InferenceState::Interrupted
    );
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let original = sqlx::query_as::<_, (String, Option<Uuid>)>(
        "SELECT state,response_message_id FROM public.deep_submissions WHERE id=$1",
    )
    .bind(first.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(original, ("interrupted".into(), None));
    let replacement = submission(&pool, replacement_input).await;
    let request = store
        .read(replacement.lease.unwrap())
        .await
        .unwrap()
        .request;
    let prompt = request["prompt"].as_str().unwrap();
    assert!(prompt.contains(original_text) && prompt.contains(replacement_text));
    assert!(!prompt.contains("@steer") && !request.to_string().contains(ordinary_text));
    assert!(submission(&pool, ordinary_input).await.lease.is_none());
    assert_eq!(submission(&pool, stopped_input).await.state, "cancelled");
    let mut origin: Value = sqlx::query_scalar(
        "SELECT authority->'origin_claim' FROM public.llm_inferences WHERE id=$1",
    )
    .bind(replacement.lease.unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    origin.as_object_mut().unwrap().remove("kind");
    let replacement_claim: DeepClaim = serde_json::from_value(origin).unwrap();
    assert!(claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    sqlx::query("UPDATE public.messenger_messages SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(original_input)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    sqlx::query("UPDATE public.messenger_messages SET deleted_at=NULL,text='Synthetic altered input' WHERE id=$1")
        .bind(original_input).execute(&pool).await.unwrap();
    assert!(!claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    sqlx::query("UPDATE public.messenger_messages SET text=$2 WHERE id=$1")
        .bind(original_input)
        .bind(format!("@deep {original_text}"))
        .execute(&pool)
        .await
        .unwrap();
    assert!(claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    let (source_connection, source_service, source_sender) = sqlx::query_as::<_, (i32,i32,Uuid)>(
        "SELECT connection_id,service_id,sender_messenger_user_id FROM public.messenger_messages WHERE id=$1",
    ).bind(original_input).fetch_one(&pool).await.unwrap();
    let other_service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema) VALUES($1,'Synthetic alternate','','{}') RETURNING id",
    ).bind(format!("steer-alt-{unique}")).fetch_one(&pool).await.unwrap();
    let other_connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES($1,$2,true) RETURNING id",
    ).bind(other_service).bind(agent).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE public.messenger_messages SET connection_id=$2,service_id=$3 WHERE id=$1")
        .bind(original_input)
        .bind(other_connection)
        .bind(other_service)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    sqlx::query("UPDATE public.messenger_messages SET connection_id=$2,service_id=$3,sender_messenger_user_id=NULL WHERE id=$1")
        .bind(original_input).bind(source_connection).bind(source_service).execute(&pool).await.unwrap();
    assert!(!claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    sqlx::query("UPDATE public.messenger_messages SET sender_messenger_user_id=$2 WHERE id=$1")
        .bind(original_input)
        .bind(source_sender)
        .execute(&pool)
        .await
        .unwrap();
    assert!(claim_is_authorized(&pool, &encryption, &replacement_claim).await);
    finish_reply(
        &pool,
        &store,
        &encryption,
        &replacement,
        "Synthetic durable replacement",
    )
    .await;

    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let another = submission(&pool, another_input).await;
    assert_eq!(another.state, "running");
    let request = store.read(another.lease.unwrap()).await.unwrap().request;
    assert_eq!(request["prompt"], "Another stored direction");
    assert!(submission(&pool, ordinary_input).await.lease.is_none());
    finish_reply(
        &pool,
        &store,
        &encryption,
        &another,
        "Synthetic next direction reply",
    )
    .await;
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let ordinary = submission(&pool, ordinary_input).await;
    let request = store.read(ordinary.lease.unwrap()).await.unwrap().request;
    assert_eq!(request["prompt"], ordinary_text);
    let history = request["history"].to_string();
    assert!(history.contains("Synthetic durable replacement") && !history.contains("@steer"));
    finish_reply(
        &pool,
        &store,
        &encryption,
        &ordinary,
        "Synthetic normal reply",
    )
    .await;

    // A natural completion leaves a later direction queued and does not
    // fabricate a successful SDK acknowledgement or duplicate its history.
    let natural_input = start(
        client,
        &messages,
        &bearer,
        "@deep Synthetic naturally completed request",
    )
    .await;
    let natural = submission(&pool, natural_input).await;
    let late_input = start(client, &messages, &bearer, "@steer Keep this later request").await;
    finish_reply(
        &pool,
        &store,
        &encryption,
        &natural,
        "Synthetic natural reply",
    )
    .await;
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let late = submission(&pool, late_input).await;
    let request = store.read(late.lease.unwrap()).await.unwrap().request;
    assert_eq!(request["prompt"], "Keep this later request");
    assert!(
        request["history"]
            .to_string()
            .contains("Synthetic natural reply")
    );
    assert!(submission(&pool, natural_input).await.reply.is_some());
    finish_reply(&pool, &store, &encryption, &late, "Synthetic later reply").await;

    let stopping_input = start(
        client,
        &messages,
        &bearer,
        "Synthetic request stopped before acknowledgement",
    )
    .await;
    let stopping = submission(&pool, stopping_input).await;
    let active = store.claim(stopping.lease.unwrap()).await.unwrap().unwrap();
    let preserved_input = start(
        client,
        &messages,
        &bearer,
        "@steer Preserve direction after Stop",
    )
    .await;
    let preserved = submission(&pool, preserved_input).await;
    assert_eq!(
        client
            .post(format!("{deep}/{}/stop", stopping.id))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let request: InferenceRequest = serde_json::from_value(active.request).unwrap();
    let mut stopped = AIResult::new(&request);
    stopped.fail(InferenceError::Cancelled);
    stopped
        .metadata
        .insert("native_deep_redirect".into(), json!(preserved.id));
    store.finish(&active.lease, &stopped, true).await.unwrap();
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let preserved = submission(&pool, preserved_input).await;
    let request = store.read(preserved.lease.unwrap()).await.unwrap().request;
    assert_eq!(request["prompt"], "Preserve direction after Stop");
    finish_reply(
        &pool,
        &store,
        &encryption,
        &preserved,
        "Synthetic preserved reply",
    )
    .await;

    let altered_input = start(
        client,
        &messages,
        &bearer,
        "Synthetic request edited before acknowledgement",
    )
    .await;
    let altered = submission(&pool, altered_input).await;
    let active = store.claim(altered.lease.unwrap()).await.unwrap().unwrap();
    let kept_input = start(
        client,
        &messages,
        &bearer,
        "@steer Keep after original edit",
    )
    .await;
    let kept = submission(&pool, kept_input).await;
    sqlx::query(
        "UPDATE public.messenger_messages SET text='Altered before acknowledgement' WHERE id=$1",
    )
    .bind(altered_input)
    .execute(&pool)
    .await
    .unwrap();
    let request: InferenceRequest = serde_json::from_value(active.request).unwrap();
    let mut stale_ack = AIResult::new(&request);
    stale_ack.fail(InferenceError::Cancelled);
    stale_ack
        .metadata
        .insert("native_deep_redirect".into(), json!(kept.id));
    store.finish(&active.lease, &stale_ack, true).await.unwrap();
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let kept = submission(&pool, kept_input).await;
    let request = store.read(kept.lease.unwrap()).await.unwrap().request;
    assert_eq!(request["prompt"], "Keep after original edit");
    finish_reply(
        &pool,
        &store,
        &encryption,
        &kept,
        "Synthetic preserved request reply",
    )
    .await;

    let entitled_input = start(
        client,
        &messages,
        &bearer,
        "Synthetic active dialogue without a send grant",
    )
    .await;
    let entitled = submission(&pool, entitled_input).await;
    let active = store.claim(entitled.lease.unwrap()).await.unwrap().unwrap();
    let denied_input = start(client, &messages, &bearer, "@steer Revoke the chosen role").await;
    let denied = submission(&pool, denied_input).await;
    let alternate_role: i32 =
        sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(format!("steer-grant-alt-{unique}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(owner)
        .bind(alternate_role)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='CHAT_SEND'",
    ).bind(alternate_role).execute(&pool).await.unwrap();
    sqlx::query(
        "DELETE FROM public.role_privileges AS selected USING public.privileges p
         WHERE selected.role_id=$1 AND selected.privilege_id=p.id AND p.code='CHAT_SEND'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    let mut origin = active.authority.origin_claim.unwrap();
    origin.as_object_mut().unwrap().remove("kind");
    let source_claim: DeepClaim = serde_json::from_value(origin).unwrap();
    assert!(claim_is_authorized(&pool, &encryption, &source_claim).await);
    let request: InferenceRequest = serde_json::from_value(active.request).unwrap();
    let mut denied_ack = AIResult::new(&request);
    denied_ack.fail(InferenceError::Cancelled);
    denied_ack
        .metadata
        .insert("native_deep_redirect".into(), json!(denied.id));
    store
        .finish(&active.lease, &denied_ack, true)
        .await
        .unwrap();
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let denied = submission(&pool, denied_input).await;
    assert_eq!(denied.state, "failed");
    assert!(denied.lease.is_none());

    sqlx::query(
        "UPDATE public.llm_providers p SET catalog_code=NULL
         FROM public.llms m WHERE m.id=$1 AND m.llm_provider_id=p.id",
    )
    .bind(model)
    .execute(&pool)
    .await
    .unwrap();
    server.abort();
}

async fn start(client: &reqwest::Client, messages: &str, bearer: &str, text: &str) -> Uuid {
    let (status, result) = send(
        client,
        messages,
        Some(bearer),
        &json!({"client_message_id":Uuid::new_v4(),"text":text}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{result:?}");
    serde_json::from_value(result["id"].clone()).unwrap()
}

async fn submission(pool: &PgPool, input_id: Uuid) -> Submission {
    sqlx::query_as(
        "SELECT id,session_id,state,redirects_submission_id AS redirect,lease_token AS lease,response_message_id AS reply
         FROM public.deep_submissions WHERE message_id=$1",
    ).bind(input_id).fetch_one(pool).await.unwrap()
}

async fn first_running(pool: &PgPool, room: Uuid) -> Submission {
    sqlx::query_as(
        "SELECT d.id,d.session_id,d.state,d.redirects_submission_id AS redirect,
                d.lease_token AS lease,d.response_message_id AS reply
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
         WHERE s.room_id=$1 AND d.state='running'",
    )
    .bind(room)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn finish_reply(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: &Encryption,
    submission: &Submission,
    text: &str,
) {
    let id = submission.lease.unwrap();
    let claim = store.claim(id).await.unwrap().unwrap();
    let request: InferenceRequest = serde_json::from_value(claim.request).unwrap();
    let mut result = AIResult::new(&request);
    result.result = text.into();
    store.finish(&claim.lease, &result, false).await.unwrap();
    execution::project_terminal(pool, store, id, Some(encryption))
        .await
        .unwrap();
}

async fn claim_is_authorized(pool: &PgPool, encryption: &Encryption, claim: &DeepClaim) -> bool {
    let mut db = pool.begin().await.unwrap();
    let allowed = authorize_deep(&mut db, claim, Some(encryption))
        .await
        .is_ok();
    db.rollback().await.unwrap();
    allowed
}
