use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::llm::rig::provider_transport;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_inference_http_management_visibility_does_not_transfer_execution_authority() {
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

    let (owner_id, owner) = token(&pool, "owner", false).await;
    let (manager_id, manager) = token(&pool, "manager", true).await;
    let marker = Uuid::new_v4();
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Fixture','N') RETURNING id)
         INSERT INTO agents(user_id,title_id,first_name,last_name,code)
         SELECT $1,id,'Synthetic','Assistant',$2 FROM title RETURNING id",
    )
    .bind(owner_id)
    .bind(format!("scope-{marker}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url) VALUES($1,'http://127.0.0.1:1/v1') RETURNING id",
    )
    .bind(format!("Synthetic inference command provider {marker}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'synthetic-model','Synthetic inference command') RETURNING id",
    )
    .bind(provider)
    .bind(format!("synthetic-model-{marker}"))
    .fetch_one(&pool)
    .await
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/llm/openai/inferences",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap();
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let response = client
        .post(format!("{url}?prepared=true"))
        .bearer_auth(&owner)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "llm_id": model,
                "agent_id":agent,
                "prompt": "Synthetic prompt",
                "purpose": "test.inference_ownership",
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let prepared: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let id: Uuid = serde_json::from_value(prepared["id"].clone()).unwrap();
    let read = format!("{url}/{id}");
    let command = format!("{read}/commands");
    let snapshot = client
        .get(&read)
        .bearer_auth(&manager)
        .send()
        .await
        .unwrap();
    assert_eq!(snapshot.status(), StatusCode::OK);
    let snapshot: Value = serde_json::from_slice(&snapshot.bytes().await.unwrap()).unwrap();
    assert_eq!(snapshot["status"], "prepared");

    let send = |token: &str, action: &str| {
        client
            .post(&command)
            .bearer_auth(token)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(json!({"action": action}).to_string())
            .send()
    };
    let store = InferenceStore::new(pool.clone());
    let internal_id = Uuid::new_v4();
    store
        .create(
            internal_id,
            &json!({
                "llm_id": model,
                "prompt": "Synthetic conversation history",
                "purpose": "conversation.text",
                "origin": {"kind": "conversation", "round_id": Uuid::new_v4()},
            }),
            &InferenceAuthority {
                requester_user_id: Some(owner_id),
                source_kind: Some("conversation".into()),
                origin_claim: Some(json!({"kind": "round"})),
                ..Default::default()
            },
            true,
        )
        .await
        .unwrap();
    for token in [&owner, &manager] {
        for endpoint in [
            format!("{url}/{internal_id}"),
            format!("{url}/{internal_id}/events"),
        ] {
            assert_eq!(
                client
                    .get(endpoint)
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NOT_FOUND,
            );
        }
        assert_eq!(
            client
                .post(format!("{url}/{internal_id}/commands"))
                .bearer_auth(token)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(r#"{"action":"start"}"#)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND,
        );
    }
    assert_eq!(
        send(&manager, "start").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store.read(id).await.unwrap().status,
        super::super::store::InferenceState::Prepared
    );
    assert_eq!(
        send(&owner, "start").await.unwrap().status(),
        StatusCode::OK
    );
    let (observer_id, observer) = token(&pool, "temporary", true).await;
    let events = format!("{read}/events");
    let stream = tokio::time::timeout(
        Duration::from_secs(5),
        client.get(&events).bearer_auth(&observer).send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stream.status(), StatusCode::OK);
    sqlx::query("UPDATE public.user_tokens SET enabled=false WHERE user_id=$1")
        .bind(observer_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(&owner, "pause").await.unwrap().status(),
        StatusCode::OK
    );
    let withheld = tokio::time::timeout(Duration::from_secs(5), stream.bytes())
        .await
        .unwrap()
        .unwrap();
    assert!(withheld.is_empty());
    let published = client
        .get(&events)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(published.status(), StatusCode::OK);
    assert!(published.text().await.unwrap().contains("event: result"));
    for action in ["resume", "replay"] {
        assert_eq!(
            send(&manager, action).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let paused = store.read(id).await.unwrap();
    assert_eq!(paused.status, super::super::store::InferenceState::Paused);
    assert_eq!(paused.attempts.len(), 1);
    let replays: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_inferences WHERE replay_of_id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(replays, 0);
    sqlx::query("UPDATE agents SET user_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(manager_id)
        .execute(&pool)
        .await
        .unwrap();
    for action in ["resume", "replay"] {
        assert_eq!(
            send(&owner, action).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(store.read(id).await.unwrap().attempts.len(), 1);
    sqlx::query("UPDATE agents SET user_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(owner_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(&owner, "resume").await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        send(&owner, "replay").await.unwrap().status(),
        StatusCode::OK
    );
    server.abort();
}

pub(in crate::app::llm) async fn token(pool: &PgPool, name: &str, manager: bool) -> (i32, String) {
    let marker = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("inference-{name}-{marker}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("inference-{name}-{marker}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='LLM_API_ACCESS' OR ($2 AND code='AGENT_MANAGE_ALL')",
    )
    .bind(role)
    .bind(manager)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_{name}_{marker}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Synthetic inference test','synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}
