use reqwest::Client;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_harness_policy_http_preserves_legacy_limits_and_rejects_stale_writes() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().max_connections(6).connect(&url).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await.unwrap(), "rust_test");
    let limited_editor = grant(&pool, &[EDIT]).await;
    let operator = grant(&pool, &[EDIT, MANAGE_ALL, "WORK_CONFIG_ACCESS"]).await;
    let policy_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.harness_execution_configurations (id, provider_code, revision, policy) VALUES ($1,'claude_embedded',4,$2)")
        .bind(policy_id).bind(json!({"max_parallel_tasks": 3, "disabled_capabilities": ["execute"]}))
        .execute(&pool).await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = format!("http://{}/api/harnesses", listener.local_addr().unwrap());
    let list_url = format!("{settings}/execution-configurations");
    let policy_url = format!("{list_url}/claude_embedded");
    let app = routes().with_state(AppState {
        pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder().no_proxy().build().unwrap();

    assert_eq!(client.get(&list_url).send().await.unwrap().status().as_u16(), 401);
    let configurations: Vec<Value> = client.get(&list_url).bearer_auth(&limited_editor)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let saved = configurations.iter().find(|row| row["provider_code"] == "claude_embedded").unwrap();
    assert_eq!(saved["revision"], 4);
    assert_eq!(saved["descriptor"]["policy"]["max_parallel_work_items"], 3);
    assert!(saved["descriptor"]["policy"].get("max_parallel_tasks").is_none());
    assert_eq!(saved["descriptor"]["unavailable"]["execute"], "disabled_by_configuration");
    let internal = configurations.iter().find(|row| row["provider_code"] == "internal").unwrap();
    assert_eq!(internal["revision"], 4);
    assert_eq!(internal["descriptor"]["policy"]["max_parallel_work_items"], 3);
    assert_eq!(internal["descriptor"]["policy"]["disabled_capabilities"], json!([]));
    let pipelines: Vec<Value> = client.get(format!("{settings}/pipeline-options")).bearer_auth(&operator)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(pipelines.iter().any(|entry| entry["provider_code"] == "internal" && entry["pipeline_policy"]["use_planner"] == true));

    let put = |bearer: &str, body: Value| client.put(&policy_url).bearer_auth(bearer).json(&body);
    let changes = |limit| json!({"expected_revision": 4, "policy": {"max_parallel_work_items": limit}});
    assert_eq!(put(&limited_editor, changes(9)).send().await.unwrap().status().as_u16(), 403);
    assert_eq!(put(&operator, json!({"expected_revision": 4, "policy": {"max_parallel_tasks": 9}}))
        .send().await.unwrap().status().as_u16(), 422);
    let internal_url = format!("{list_url}/internal");
    let (first, second) = tokio::join!(
        client.put(&internal_url).bearer_auth(&operator).json(&changes(5)).send(),
        put(&operator, changes(6)).send(),
    );
    let mut replies = [first.unwrap(), second.unwrap()];
    replies.sort_by_key(|response| response.status().as_u16());
    let [accepted, conflict] = replies;
    assert_eq!(accepted.status().as_u16(), 200);
    assert_eq!(conflict.status().as_u16(), 409);
    let winner: Value = accepted.json().await.unwrap();
    assert_eq!(winner["revision"], 5);
    let limit = winner["descriptor"]["policy"]["max_parallel_work_items"].as_i64().unwrap();
    assert!([5, 6].contains(&limit));
    let mut tx = pool.begin().await.unwrap();
    let effective = configuration::load_for_execution(&mut tx, "claude_embedded").await.unwrap();
    assert_eq!(effective.max_parallel_work_items, Some(limit));
    assert_eq!(effective.disabled_capabilities.contains("execute"), limit == 5);
    let internal = configuration::load_for_execution(&mut tx, "internal").await.unwrap();
    assert_eq!(internal.max_parallel_work_items, Some(limit));
    assert!(internal.disabled_capabilities.is_empty());
    let raw: Value = sqlx::query_scalar("SELECT policy FROM public.harness_execution_configurations WHERE provider_code = 'internal'")
        .fetch_one(&mut *tx).await.unwrap();
    assert_eq!(raw["max_parallel_work_items"], limit);
    assert!(raw.get("max_parallel_tasks").is_none());
    tx.commit().await.unwrap();

    server.abort();
    sqlx::query("DELETE FROM public.harness_execution_configurations WHERE id = $1 OR provider_code = 'internal'")
        .bind(policy_id).execute(&pool).await.unwrap();
}

async fn grant(pool: &PgPool, privileges: &[&str]) -> String {
    grant_user(pool, privileges).await.1
}

async fn grant_user(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let identity = Uuid::new_v4().simple().to_string();
    let token = format!("ut_harness_{identity}");
    let user: i32 = sqlx::query_scalar("INSERT INTO public.users (email, hashed_password, is_active) VALUES ($1,'synthetic',true) RETURNING id")
        .bind(format!("harness-{identity}@example.invalid")).fetch_one(pool).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("harness-{identity}")).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(role).bind(privileges).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user).bind(role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled) VALUES ($1,'synthetic',encode(sha256(convert_to($2,'UTF8')),'hex'),true)")
        .bind(user).bind(&token).execute(pool).await.unwrap();
    (user, token)
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_harness_catalogue_keeps_disabled_selections_with_live_scope() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().max_connections(6).connect(&url).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await.unwrap(), "rust_test");
    let (owner, owner_token) = grant_user(&pool, &["AGENT_EDIT"]).await;
    let (peer, peer_token) = grant_user(&pool, &["AGENT_ACCESS"]).await;
    let global_token = grant(&pool, &["AGENT_ACCESS", MANAGE_ALL]).await;
    let config_token = grant(&pool, &[ACCESS]).await;
    let denied_token = grant(&pool, &["WORK_CONFIG_ACCESS"]).await;
    let external = Uuid::new_v4();
    let label = format!("Synthetic retired selection {external}");
    let secret = "synthetic-harness-secret-not-for-disclosure";
    sqlx::query("INSERT INTO public.harnesses
        (id,name,provider_code,driver_code,enabled,model,base_url,api_token_encrypted,settings,last_error)
        VALUES ($1,$2,'openai_messages','openai_messages',false,'synthetic-model',$3,$4,$5,$4)")
        .bind(external).bind(&label).bind(format!("https://example.invalid/v1?token={secret}"))
        .bind(secret).bind(json!({"streams_ai_messages": false, "token": secret})).execute(&pool).await.unwrap();
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES ('Synthetic','F') RETURNING id")
        .fetch_one(&pool).await.unwrap();
    let mut agents = Vec::new();
    for (manager, driver, configured) in [(owner, "openai_messages", Some(external)), (peer, "openai_messages", Some(external)), (peer, "claude_embedded", None)] {
        let agent: i32 = sqlx::query_scalar("INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,work_harness_id)
            VALUES ($1,$2,$3,'Synthetic','Agent',$4,$5) RETURNING id")
            .bind(format!("harness-{}", Uuid::new_v4())).bind(manager).bind(title).bind(driver).bind(configured)
            .fetch_one(&pool).await.unwrap();
        let assignment = Uuid::new_v4();
        if let Some(external) = configured {
            sqlx::query("INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status,revision,runtime_token_encrypted,last_error)
                VALUES ($1,$2,$3,'openai_messages','error',5,$4,$4)")
                .bind(assignment).bind(agent).bind(external).bind(secret).execute(&pool).await.unwrap();
        }
        agents.push((agent, assignment));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/harnesses", listener.local_addr().unwrap());
    let app = routes().with_state(AppState {
        pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new();
    let list = |token: &str| client.get(format!("{base}/catalog")).bearer_auth(token);
    let select = |agent: i32, token: &str| client.get(format!("{base}/agents/{agent}")).bearer_auth(token);
    assert_eq!(client.get(format!("{base}/catalog")).send().await.unwrap().status().as_u16(), 401);
    assert_eq!(list(&denied_token).send().await.unwrap().status().as_u16(), 403);
    for (token, count) in [(&owner_token, 1), (&global_token, 2), (&config_token, 0)] {
        let response = list(token).send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
        assert!(!response.contains(secret));
        let rows: Vec<Value> = serde_json::from_str(&response).unwrap();
        let entry = rows.iter().find(|row| row["id"] == external.to_string()).unwrap();
        assert_eq!(entry["assigned_agents"], count);
        assert_eq!(entry["enabled"], false);
        assert_eq!(entry["selectable"], false);
        assert_eq!(entry["token_configured"], true);
        assert_eq!(entry["settings"], json!({"streams_ai_messages": false}));
        assert!(entry["base_url"].is_null());
    }
    let active: Vec<Value> = client.get(format!("{base}/catalog?enabled_only=true")).bearer_auth(&owner_token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(!active.iter().any(|entry| entry["id"] == external.to_string()));
    let (agent, assignment) = agents[0];
    assert_eq!(select(agent, &peer_token).send().await.unwrap().status().as_u16(), 403);
    assert_eq!(select(agent, &config_token).send().await.unwrap().status().as_u16(), 403);
    for token in [&owner_token, &global_token] {
        let response = select(agent, token).send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
        assert!(!response.contains(secret));
        let selection: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(selection["id"], assignment.to_string());
        assert_eq!(selection["harness_id"], external.to_string());
        assert_eq!(selection["name"], label);
        assert_eq!(selection["revision"], 5);
        assert_eq!(selection["lifecycle_status"], "error");
        assert_eq!(selection["token_configured"], true);
        assert!(selection["base_url"].is_null());
    }
    let embedded: Value = select(agents[2].0, &peer_token).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(embedded["internal"], true);
    assert_eq!(embedded["driver_code"], "claude_embedded");
    assert_eq!(embedded["lifecycle_status"], "error");
    assert!(embedded["harness_id"].is_null());
    sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2").bind(peer).bind(agent).execute(&pool).await.unwrap();
    assert_eq!(select(agent, &owner_token).send().await.unwrap().status().as_u16(), 403);
    assert_eq!(select(agent, &peer_token).send().await.unwrap().status().as_u16(), 200);
    server.abort();
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)").bind(agents.iter().map(|(id, _)| *id).collect::<Vec<_>>())
        .execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM public.harnesses WHERE id=$1").bind(external).execute(&pool).await.unwrap();
}
