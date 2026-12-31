use std::{fs, path::PathBuf};

use super::*;

#[tokio::test]
#[ignore = "requires PostgreSQL prepared by DbAdmin and the real packaged system skills"]
async fn postgres_chat_rig_receives_eager_product_guide_only_while_both_grants_hold() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(6)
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
    let skills_root = std::env::var_os("GALARIS_SYSTEM_SKILLS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/opt/galaris/skills"));
    let guide = fs::read_to_string(skills_root.join("galaris-knowledge/SKILL.md")).unwrap();
    let guide = guide.trim_end();
    assert!(!guide.is_empty());
    let (skill, global_enabled): (i32, bool) = sqlx::query_as(
        "SELECT id, global_enabled FROM public.skills WHERE code='galaris-knowledge' AND system AND deleted_at IS NULL",
    ).fetch_one(&pool).await.unwrap();
    assert!(!global_enabled);

    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let release_first = Arc::new(Notify::new());
    release_first.notify_one();
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state((prompts.clone(), release_first));
    let upstream =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });

    let room = Uuid::new_v4();
    let (owner, email) = new_user(&pool, &format!("knowledge-rig-{room}")).await;
    let (agent, _, _, _) = create_room(&pool, room, owner, &upstream_url).await;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("knowledge-rig-{room}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','SKILL_ASSIGN')")
        .bind(role).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='galaris' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    catalogue(&pool, connection, "enabled").await;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(owner, &email, role, &key);
    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let messages = format!("{origin}/api/chat/rooms/{room}/messages");
    let assignment = format!("{origin}/api/skills/{skill}/authorization/agents/{agent}");
    let router = routes()
        .merge(crate::app::skill::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: shutdown.clone(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let store = InferenceStore::new(pool.clone());

    for (phase, expected) in [
        ("unassigned", false),
        ("enabled", true),
        ("catalogue_ask", false),
        ("catalogue_restored", true),
        ("connection_revoked_after_enqueue", false),
        ("skill_revoked", false),
    ] {
        if matches!(phase, "enabled" | "skill_revoked") {
            let enabled = phase == "enabled";
            let response = client
                .put(&assignment)
                .bearer_auth(&bearer)
                .json(&json!({"state": if enabled { "enabled" } else { "disabled" }}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.json::<Value>().await.unwrap()["effective"],
                enabled
            );
        }
        match phase {
            "catalogue_ask" => catalogue(&pool, connection, "ask").await,
            "catalogue_restored" => catalogue(&pool, connection, "enabled").await,
            "skill_revoked" => active(&pool, connection, true).await,
            _ => {}
        }
        let body = json!({"client_message_id":Uuid::new_v4(),"text":format!("Question synthétique {phase}")});
        let (status, receipt) = send(client, &messages, Some(&bearer), &body).await;
        assert_eq!(status, StatusCode::CREATED, "{phase}: {receipt}");
        let (round, attempt) = queued(&pool, room).await;
        if phase == "connection_revoked_after_enqueue" {
            active(&pool, connection, false).await;
        }
        worker::execute(attempt, &store, &pool, Some(&encryption), &shutdown)
            .await
            .unwrap();
        let physical = prompts.lock().unwrap().last().cloned().unwrap();
        let messages = physical["messages"]
            .as_array()
            .expect("Synthetic provider saw no messages");
        let system = messages
            .iter()
            .find(|message| message["role"] == "system")
            .map(message_text)
            .expect("Synthetic provider saw no system message");
        assert_eq!(
            system.contains(guide),
            expected,
            "history or a stale grant on phase {phase}"
        );
        assert!(system.contains("Fixture Assistant"));
        assert_eq!(
            message_text(messages.last().unwrap()),
            body["text"].as_str().unwrap()
        );
        let (call, compact, status): (Uuid, bool, String) = sqlx::query_as(
            "SELECT c.id, coalesce(c.system_prompt,'')=''
                 AND coalesce(ev.payload#>>'{request,system_prompt}','')=''
                 AND coalesce(i.request->>'system_prompt','')=''
                 AND NOT (r.execution_result ?| ARRAY['prompt','system_prompt','messages','result']),
                 r.status
             FROM public.llm_calls c
             JOIN public.llm_call_events ev ON ev.call_id=c.id AND ev.sequence=1
             JOIN public.llm_inferences i ON i.id=ev.inference_id
             JOIN public.conversation_rounds r ON r.id=c.conversation_round_id
             WHERE r.id=$1",
        ).bind(round).fetch_one(&pool).await.unwrap();
        assert_eq!(status, "SUCCEEDED");
        assert!(compact, "Chat must not duplicate the run transcript in SQL");
        let trace =
            crate::app::inference::store::hydrate_trace(&mut *pool.acquire().await.unwrap(), call)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(trace["system_prompt"], system);
        let frozen = store.read(attempt).await.unwrap().request;
        assert!(!frozen["system_prompt"].as_str().unwrap().contains(guide));
    }
    assert_eq!(prompts.lock().unwrap().len(), 6);
    shutdown.cancel();
    server.abort();
    upstream.abort();
}

fn message_text(message: &Value) -> String {
    let content = &message["content"];
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    content
        .as_array()
        .expect("Unsupported synthetic text shape")
        .iter()
        .map(|part| part["text"].as_str().expect("Expected a textual part"))
        .collect()
}

async fn catalogue(pool: &PgPool, connection: i32, state: &str) {
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'documentation_catalog',$2,$3)
         ON CONFLICT(connection_id,capability_kind,function_name)
         DO UPDATE SET enabled=EXCLUDED.enabled,state=EXCLUDED.state",
    )
    .bind(connection)
    .bind(state == "enabled")
    .bind(state)
    .execute(pool)
    .await
    .unwrap();
}

async fn active(pool: &PgPool, connection: i32, active: bool) {
    sqlx::query("UPDATE public.connections SET active=$2 WHERE id=$1")
        .bind(connection)
        .bind(active)
        .execute(pool)
        .await
        .unwrap();
}
