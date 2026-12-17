use std::sync::Arc;

use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::{tests::role, *};
use crate::{
    app::{
        chat::{
            history_router, message_router,
            message_router::tests::{create_room, new_user, token},
        },
        llm::rig::provider_transport,
    },
    core::params::{self, crypto::Encryption},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_deep_fork_copies_only_its_cutoff_and_continues_from_canonical_text() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(4)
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
    let room_id = Uuid::new_v4();
    let unique = room_id.simple();
    let (owner, owner_email) = new_user(&pool, &format!("fork-owner-{unique}")).await;
    let (agent, connection, service, sender) =
        create_room(&pool, room_id, owner, "http://fixture.invalid/v1").await;
    let manage = role(&pool, &format!("fork-manager-{unique}"), MANAGE).await;
    let reader = role(&pool, &format!("fork-reader-{unique}"), ACCESS).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')",
    )
    .bind(manage)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,true),($1,$3,false)",
    ).bind(owner).bind(manage).bind(reader).execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let auth_key = params::auth_key(&pool, &encryption).await.unwrap();
    let manager = token(owner, &owner_email, manage, &auth_key);
    let reader = token(owner, &owner_email, reader, &auth_key);
    let provider: i32 = sqlx::query_scalar(
        "UPDATE public.llm_providers p SET catalog_code = 'anthropic-api', api_key = $2
         FROM public.llms m JOIN public.llm_profiles profile ON profile.text_low_llm_id = m.id
              JOIN public.agents a ON a.profile_id = profile.id
         WHERE a.id = $1 AND p.id = m.llm_provider_id RETURNING p.id",
    )
    .bind(agent)
    .bind(encryption.encrypt("synthetic-claude-credential"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.llm_profiles p SET text_standard_llm_id = p.text_low_llm_id
         FROM public.agents a WHERE a.id = $1 AND a.profile_id = p.id",
    )
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET agent_driver = 'internal' WHERE id = $1")
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let session_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target, native_history)
         VALUES ($1,$2,$3,$4,'claude_embedded',$5,'synthetic-source-only-history')",
    )
    .bind(session_id).bind(room_id).bind(agent).bind(owner)
    .bind(json!({
        "provider_code":"claude_embedded", "target_ref":format!("agent:{agent}:driver:claude_embedded"),
        "transport":"embedded", "ready":true, "revision":"", "metadata":{"rust_native_text":true},
    }))
    .execute(&pool).await.unwrap();
    let assistant = sqlx::query_scalar(
        "SELECT id FROM public.messenger_users WHERE service_id = $1 AND agent_id = $2",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let source = Fixture {
        pool: &pool,
        room_id,
        connection,
        service,
        sender,
        assistant,
        owner,
        session_id,
    };
    let (early, input, reply) = source.turn("First question", "First answer", false).await;
    let (later, _, _) = source.turn("Later question", "Later answer", true).await;
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let router = routes()
        .merge(history_router::routes())
        .nest("/coexist", history_router::coexist_routes())
        .merge(message_router::routes());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = format!("{origin}/api/chat/rooms");
    let server = tokio::spawn(async move {
        axum::serve(listener, router.with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let source_status = client
        .get(format!("{base}/{room_id}/deep"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(source_status["submissions"][0]["can_fork"], true);
    assert_eq!(source_status["submissions"][1]["can_fork"], false);
    // A turn requiring a checkpoint is available to the Python fork endpoint
    // while standalone Rust supports only the earlier text-only branch.
    for (prefix, expected) in [("", false), ("/coexist", true)] {
        let history: Value = client
            .get(format!(
                "{origin}{prefix}/api/chat/rooms/{room_id}/messages"
            ))
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let response = history["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["deep_submission_id"] == json!(later))
            .unwrap();
        assert_eq!(response["deep_can_fork"], expected);
    }
    let original = format!("{base}/{room_id}/deep/{early}/fork");
    assert_eq!(
        client
            .post(&original)
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(format!("{base}/{room_id}/deep/{later}/fork"))
            .bearer_auth(&manager)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let response = client
        .post(&original)
        .bearer_auth(&manager)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let branch = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{branch:?}");
    let branch_id = Uuid::parse_str(branch["id"].as_str().unwrap()).unwrap();
    assert_ne!(branch_id, room_id);
    assert_eq!(branch["label"], "Fixture (2)");
    assert_eq!(branch["unread_count"], 0);
    let status = client
        .get(format!("{base}/{branch_id}/deep"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(status["enabled"], true);
    let [cloned] = status["submissions"].as_array().unwrap().as_slice() else {
        panic!("{status:?}")
    };
    assert_eq!(cloned["state"], "completed");
    assert_eq!(cloned["sequence"], 0);
    assert_eq!(cloned["can_fork"], true);
    assert_ne!(cloned["session_id"], json!(session_id));
    let branch_session: Uuid = serde_json::from_value(cloned["session_id"].clone()).unwrap();
    assert_ne!(cloned["message_id"], json!(input));
    assert_ne!(cloned["response_message_id"], json!(reply));
    let copy_id: Uuid = serde_json::from_value(cloned["id"].clone()).unwrap();
    let messages = client
        .get(format!("{base}/{branch_id}/messages"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let [input, reply] = messages["items"].as_array().unwrap().as_slice() else {
        panic!("{messages:?}")
    };
    assert_eq!(input["text"], "First question");
    assert_eq!(reply["text"], "First answer");
    assert_eq!(reply["reply_to"], input["external_id"]);
    assert_eq!(reply["deep_submission_id"], json!(copy_id));
    assert_eq!(reply["deep_can_fork"], true);
    assert_eq!(reply["resource_uris"], json!([]));
    let (native, checkpoint, admission): (Option<String>, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT session.native_history, d.encrypted_checkpoint, d.inference_admission
         FROM public.deep_submissions d JOIN public.deep_sessions session ON session.id = d.session_id
         WHERE d.id = $1",
    ).bind(copy_id).fetch_one(&pool).await.unwrap();
    assert!(native.is_none() && checkpoint.is_none() && admission.is_none());
    assert_eq!(
        client
            .post(format!("{base}/{branch_id}/deep/{early}/fork"))
            .bearer_auth(&manager)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .post(format!("{base}/{branch_id}/deep/{copy_id}/fork"))
            .bearer_auth(&manager)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CREATED
    );
    let unreadable = "synthetic-history-no-longer-decryptable";
    sqlx::query("UPDATE public.deep_sessions SET native_history=$2 WHERE id=$1")
        .bind(branch_session)
        .bind(unreadable)
        .execute(&pool)
        .await
        .unwrap();
    let followup_id = Uuid::new_v4();
    let followup = || client.post(format!("{base}/{branch_id}/messages")).bearer_auth(&manager)
        .json(&json!({"client_message_id": followup_id, "text": "Branch question", "expected_deep":true}));
    assert_eq!(followup().send().await.unwrap().status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE public.deep_submissions SET encrypted_native_history=$2 WHERE id=$1")
        .bind(copy_id)
        .bind(unreadable)
        .execute(&pool)
        .await
        .unwrap();
    let followup = followup().send().await.unwrap();
    let status = followup.status();
    let body = followup.text().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (run, request, digest): (Uuid, Value, String) = sqlx::query_as(
        "SELECT i.id, i.request, d.inference_admission->>'canonical_history_digest' FROM public.llm_inferences i
         JOIN public.deep_submissions d ON d.lease_token = i.id
         JOIN public.messenger_messages m ON m.id = d.message_id
         WHERE m.messenger_room_id = $1 AND m.remote_message_id = $2",
    )
    .bind(branch_id)
    .bind(followup_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(digest.len(), 64);
    assert!(request.get("history").is_none());
    let request = crate::app::llm::store::hydrate_input(run, request).await.unwrap();
    assert_eq!(request["prompt"], "Branch question");
    assert_eq!(
        request["history"],
        json!([
            {"role":"user","content":"First question"},
            {"role":"assistant","content":"First answer"}
        ])
    );
    let original: String =
        sqlx::query_scalar("SELECT native_history FROM public.deep_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(original, "synthetic-source-only-history");
    let (live, saved): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT s.native_history, d.encrypted_native_history
         FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id=s.id
         WHERE s.id=$1 AND d.id=$2",
    ).bind(branch_session).bind(copy_id).fetch_one(&pool).await.unwrap();
    assert_eq!((live, saved.as_deref()), (None, Some(unreadable)));
    sqlx::query("UPDATE public.llm_providers SET catalog_code = NULL WHERE id = $1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
    server.abort();
}

struct Fixture<'a> {
    pool: &'a PgPool,
    room_id: Uuid,
    connection: i32,
    service: i32,
    sender: Uuid,
    assistant: Uuid,
    owner: i32,
    session_id: Uuid,
}

impl Fixture<'_> {
    async fn turn(&self, prompt: &str, result: &str, with_effect: bool) -> (Uuid, Uuid, Uuid) {
        let input = Uuid::new_v4();
        let reply = Uuid::new_v4();
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.messenger_messages
                (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
                 messenger_user_id, sender_messenger_user_id, requester_user_id, user_id, room_id, status, text)
             VALUES ($1,$2,$3,'internal',$4,'inbound',$5,$6,$6,$7,'user:'||$7::int::text,$5::uuid::text,'admitted',$8)",
        ).bind(input).bind(self.connection).bind(self.service).bind(input.to_string())
         .bind(self.room_id).bind(self.sender).bind(self.owner).bind(prompt)
         .execute(self.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO public.messenger_messages
                (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
                 sender_messenger_user_id, status, text, reply_to, metadata, messenger_user_id, user_id, room_id)
             VALUES ($1,$2,$3,'internal',$4,'outbound',$5,$6,'accepted',$7,$8,$9,$10,'user:'||$11::int::text,$5::uuid::text)",
        ).bind(reply).bind(self.connection).bind(self.service).bind(reply.to_string()).bind(self.room_id)
         .bind(self.assistant).bind(result).bind(input.to_string())
         .bind(json!({"deep_session":self.session_id,"deep_submission":id,"internal_fixture":"source only"}))
         .bind(self.sender).bind(self.owner)
         .execute(self.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO public.deep_submissions
                (id, session_id, message_id, response_message_id, state, last_sequence, encrypted_checkpoint)
             VALUES ($1,$2,$3,$4,'completed',0,$5)",
        ).bind(id).bind(self.session_id).bind(input).bind(reply)
         .bind(with_effect.then_some("synthetic-receipt"))
         .execute(self.pool).await.unwrap();
        (id, input, reply)
    }
}
