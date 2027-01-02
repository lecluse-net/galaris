use reqwest::Client;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_harness_switch_retires_authority_and_removal_preserves_busy_assignments() {
    use crate::core::crypto::Encryption;
    use std::sync::Arc;

    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().max_connections(6).connect(&url).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await.unwrap(), "rust_test");
    let (owner, editor) = grant_user(&pool, &["AGENT_EDIT"]).await;
    let other = grant(&pool, &["AGENT_EDIT"]).await;
    let limited = grant(&pool, &[EDIT]).await;
    let global = grant(&pool, &[EDIT, MANAGE_ALL]).await;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES ('Synthetic','F') RETURNING id",
    ).fetch_one(&pool).await.unwrap();
    let one = Uuid::new_v4();
    let two = Uuid::new_v4();
    let encryption = Arc::new(Encryption::from_master_key(
        Some("synthetic 32 byte master for Harness probe"), false,
    ).unwrap());
    let mut agents = Vec::new();
    for endpoint in [one, two] {
        sqlx::query("INSERT INTO public.harnesses
            (id,name,provider_code,driver_code,enabled,model,base_url,api_token_encrypted)
            VALUES ($1,$2,'openai_messages','openai_messages',true,'synthetic','https://synthetic.invalid/v1',$3)")
            .bind(endpoint).bind(format!("Synthetic {endpoint}")).bind(encryption.encrypt("synthetic-private"))
            .execute(&pool).await.unwrap();
        let agent: i32 = sqlx::query_scalar("INSERT INTO public.agents
            (code,user_id,title_id,first_name,last_name,agent_driver)
            VALUES ($1,$2,$3,'Synthetic','Agent','internal') RETURNING id")
            .bind(format!("harness-{endpoint}")).bind(owner).bind(title)
            .fetch_one(&pool).await.unwrap();
        agents.push(agent);
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/harnesses", listener.local_addr().unwrap());
    let app = routes().with_state(AppState {
        pool: pool.clone(), encryption: Some(encryption), secure_cookies: false, shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let select = |agent, token: &str, id| client.put(format!("{base}/agents/{agent}"))
        .bearer_auth(token).json(&json!({"harness_id":id}));
    let remove = |token: &str| client.delete(format!("{base}/catalog/{two}")).bearer_auth(token);
    assert_eq!(select(agents[0], &other, one).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    let mut identities = Vec::new();
    for id in [one, one, two] {
        let response = select(agents[0], &editor, id).send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert!(!body.contains("synthetic-private"));
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let selection: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(selection["harness_id"], json!(id));
        assert_eq!(selection["revision"], 1);
        identities.push(serde_json::from_value::<Uuid>(selection["id"].clone()).unwrap());
    }
    assert_eq!(identities[0], identities[1]);
    assert_ne!(identities[0], identities[2]);
    assert!(!sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.agent_harnesses WHERE id=$1)")
        .bind(identities[0]).fetch_one(&pool).await.unwrap());
    assert_eq!(select(agents[1], &editor, two).send().await.unwrap().status(), StatusCode::ACCEPTED);
    let held = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work (id,agent_id,label,status,paused,ai,cost)
                 VALUES ($1,$2,'Synthetic paused','DISPATCH',true,false,0)")
        .bind(held).bind(agents[1]).execute(&pool).await.unwrap();
    assert_eq!(remove(&limited).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(remove(&global).send().await.unwrap().status(), StatusCode::CONFLICT);
    let reset = || client.delete(format!("{base}/agents/{}", agents[1])).bearer_auth(&editor);
    assert_eq!(reset().send().await.unwrap().status(), StatusCode::CONFLICT);
    let assigned: i64 = sqlx::query_scalar("SELECT count(*) FROM public.agent_harnesses WHERE harness_id=$1")
        .bind(two).fetch_one(&pool).await.unwrap();
    assert_eq!(assigned, 2);
    sqlx::query("UPDATE public.work SET status='ERROR', paused=false WHERE id=$1")
        .bind(held).execute(&pool).await.unwrap();
    assert_eq!(remove(&global).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    let restored: i64 = sqlx::query_scalar("SELECT count(*) FROM public.agents a
        WHERE id=ANY($1) AND agent_driver='internal' AND work_harness_id IS NULL
          AND NOT EXISTS (SELECT FROM public.agent_harnesses h WHERE h.agent_id=a.id)")
        .bind(&agents).fetch_one(&pool).await.unwrap();
    assert_eq!(restored, 2);
    assert_eq!(select(agents[0], &editor, two).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    server.abort();
    sqlx::query("DELETE FROM public.work WHERE id=$1").bind(held).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)").bind(&agents).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM public.harnesses WHERE id=ANY($1)").bind(vec![one,two]).execute(&pool).await.unwrap();
}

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
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    connected(&pool, true);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = format!("http://{}/api/harnesses", listener.local_addr().unwrap());
    let list_url = format!("{settings}/execution-configurations");
    let policy_url = format!("{list_url}/claude_embedded");
    let app = routes().with_state(AppState {
        pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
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
    for (provider, uses_planner, efforts) in [
        ("internal", true, json!(["standard", "high"])),
        ("claude_embedded", true, json!(["standard", "high"])),
        ("openai_messages", false, json!(["standard"])),
    ] {
        let option = pipelines.iter().find(|row| row["provider_code"] == provider).unwrap();
        assert_eq!(option["pipeline_policy"], json!({
            "use_planner":uses_planner, "uses_llm_calls":uses_planner, "execution_efforts":efforts
        }));
        assert!(option.get("descriptor").is_none());
    }
    assert_eq!(client.get(format!("{settings}/pipeline-options")).bearer_auth(&limited_editor)
        .send().await.unwrap().status().as_u16(), 403);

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
    // Both descriptors project the same capacity. The winning commit must
    // invalidate the previously loaded list before its HTTP response.
    let reopened: Vec<Value> = client.get(&list_url).bearer_auth(&limited_editor)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    for code in ["internal", "claude_embedded"] {
        let current = reopened.iter().find(|row| row["provider_code"] == code).unwrap();
        assert_eq!(current["revision"], 5);
        assert_eq!(current["descriptor"]["policy"]["max_parallel_work_items"], limit);
    }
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

    let remote_url = format!("{list_url}/openai_messages");
    let update = json!({"expected_revision":0,"policy":{"disabled_capabilities":["streaming"]}});
    let remote = client.put(&remote_url).bearer_auth(&operator).json(&update)
        .send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(remote["revision"], 1);
    assert_eq!(remote["descriptor"]["unavailable"]["streaming"], "disabled_by_configuration");
    assert!(remote["descriptor"]["effective"].as_array().unwrap().contains(&json!("execute")));
    assert_eq!(client.put(&remote_url).bearer_auth(&operator).json(&update)
        .send().await.unwrap().status().as_u16(), 409);
    let native: Vec<Value> = client.get(&list_url).bearer_auth(&operator)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let native_external = native.iter().find(|row| row["provider_code"] == "openai_messages").unwrap();
    assert_eq!(native_external["revision"], 1);
    assert_eq!(native_external["descriptor"]["effective"], json!(["execute"]));
    connected(&pool, false);
    sqlx::query("DELETE FROM public.harness_execution_configurations WHERE provider_code='openai_messages'")
        .execute(&pool).await.unwrap();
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
    let (owner, owner_token) = grant_user(&pool, &["AGENT_EDIT", "WORK_EDIT"]).await;
    let (peer, peer_token) = grant_user(&pool, &["AGENT_ACCESS", "WORK_EDIT"]).await;
    let global_token = grant(&pool, &["AGENT_ACCESS", MANAGE_ALL, "WORK_EDIT"]).await;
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
    let app = routes().merge(crate::app::harnesses::execution_port::work::native_router::harness_control_routes()).with_state(AppState {
        pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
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
    let endpoint = format!("{base}/catalog/{external}");
    assert_eq!(client.get(&endpoint).bearer_auth(&owner_token).send().await.unwrap().status().as_u16(), 403);
    let data = client.get(&endpoint).bearer_auth(&config_token).send().await.unwrap()
        .error_for_status().unwrap().text().await.unwrap();
    assert!(!data.contains(secret));
    let detail: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(detail["enabled"], false);
    assert_eq!(detail["assigned_agents"], 0);
    assert_eq!(detail["capabilities"], json!(["execute","streaming"]));
    assert_eq!(detail["max_parallel_work_items"], 1);
    assert_eq!(detail["selectable"], false);
    let providers: Value = client.get(format!("{base}/providers")).bearer_auth(&owner_token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(providers[0]["code"], detail["provider_code"]);
    assert_eq!(providers[0]["capabilities"], detail["capabilities"]);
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

    // The form checks open roots before switching a Harness. Failed attempts
    // remain visible until the root settles, including historical retries.
    let blockers = |token: &str| client.get(format!("{base}/agents/{agent}/work-blockers")).bearer_auth(token);
    let no_edit = grant(&pool, &[MANAGE_ALL, "WORK_ACCESS"]).await;
    for token in [&peer_token, &no_edit] {
        assert_eq!(blockers(token).send().await.unwrap().status().as_u16(), 403);
    }
    let retry = Uuid::new_v4();
    let paused = Uuid::new_v4();
    let mut ids = Vec::new();
    for (id, label, owner, parent, status, held, deleted) in [
        (retry, "Retry", agent, None, "EXEC", false, false),
        (paused, "Paused", agent, None, "DISPATCH", true, false),
        (Uuid::new_v4(), "Child", agent, Some(paused), "EXEC", true, false),
        (Uuid::new_v4(), "Deleted", agent, None, "EXEC", false, true),
        (Uuid::new_v4(), "Finished", agent, None, "SUCCESS", false, false),
        (Uuid::new_v4(), "Failed", agent, None, "ERROR", true, false),
        (Uuid::new_v4(), "Other", agents[1].0, None, "EXEC", false, false),
    ] {
        sqlx::query("INSERT INTO public.work
            (id,label,agent_id,parent_id,status,paused,ai,cost,deleted_at,last_error,next_attempt_at)
            VALUES($1,$2,$3,$4,$5::workstatus,$6,false,0,CASE WHEN $7 THEN now() END,$8,now()+interval '1 hour')")
            .bind(id).bind(label).bind(owner).bind(parent).bind(status).bind(held).bind(deleted)
            .bind(secret).execute(&pool).await.unwrap();
        ids.push(id);
    }
    for token in [&owner_token, &global_token] {
        let result: Value = blockers(token).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(result, json!({
            "paused_work_items":[{"id":paused,"label":"Paused"}],
            "active_count":1,"active_work_items":[{"id":retry,"label":"Retry"}]
        }));
    }
    let terminate = |token: &str| client.post(format!(
        "{base}/agents/{agent}/work-blockers/terminate-paused"
    )).bearer_auth(token);
    for token in [&peer_token, &no_edit] {
        assert_eq!(terminate(token).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    // Let authentication succeed, then revoke the manager's API token while
    // the initial blocker inspection is waiting for the agent. The later
    // termination transaction must not rely on that earlier authentication.
    let mut inspection = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.agents WHERE id=$1 FOR NO KEY UPDATE")
        .bind(agent)
        .fetch_one(&mut *inspection)
        .await
        .unwrap();
    let revoke = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                    AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *inspection)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("The harness change never reached the blocker inspection");
        let changed = sqlx::query(
            "UPDATE public.user_tokens SET enabled=false
             WHERE token_hash=encode(sha256(convert_to($1,'UTF8')),'hex') AND enabled",
        )
        .bind(&global_token)
        .execute(&mut *inspection)
        .await
        .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        inspection.commit().await.unwrap();
    };
    let (_, reply) = tokio::join!(revoke, terminate(&global_token).send());
    assert_eq!(reply.unwrap().status(), StatusCode::UNAUTHORIZED);
    let unchanged: Value = blockers(&owner_token).send().await.unwrap().json().await.unwrap();
    assert_eq!(unchanged["paused_work_items"], json!([{"id":paused,"label":"Paused"}]));

    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    for _ in 0..2 {
        let remaining: Value = terminate(&owner_token).send().await.unwrap()
            .error_for_status().unwrap().json().await.unwrap();
        assert_eq!(remaining, json!({
            "paused_work_items":[], "active_count":1,
            "active_work_items":[{"id":retry,"label":"Retry"}]
        }));
    }
    // Interrupt the owner at the stop commit, then publish the projection
    // after dependent goals settle. Repeating the request emits neither twice.
    crate::core::websocket::notify(
        &mut *pool.acquire().await.unwrap(), "test.end", None, Value::Null,
    ).await.unwrap();
    let events = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let mut events = Vec::new();
        loop {
            let notice = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            match event["name"].as_str() {
                Some("test.end") => break events,
                Some(name @ ("work_control.wake" | "task.update")) => {
                    assert_eq!(event["data"]["id"], json!(paused));
                    events.push(name.to_owned());
                }
                _ => {}
            }
        }
    }).await.unwrap();
    assert_eq!(events, ["work_control.wake", "task.update"]);
    let stopped: bool = sqlx::query_scalar(
        "SELECT status='ERROR' AND NOT paused AND next_attempt_at IS NULL AND revision=2
         AND NOT EXISTS (SELECT FROM public.work child WHERE child.parent_id=w.id AND NOT child.paused)
         FROM public.work w WHERE w.id=$1",
    ).bind(paused).fetch_one(&pool).await.unwrap();
    assert!(stopped);
    drop(notices);
    sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2").bind(peer).bind(agent).execute(&pool).await.unwrap();
    assert_eq!(blockers(&owner_token).send().await.unwrap().status().as_u16(), 403);
    sqlx::query("DELETE FROM public.work WHERE id=ANY($1)").bind(&ids).execute(&pool).await.unwrap();
    let empty: Value = blockers(&peer_token).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(empty, json!({"paused_work_items":[],"active_count":0,"active_work_items":[]}));
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1").bind(agent).execute(&pool).await.unwrap();
    assert_eq!(blockers(&peer_token).send().await.unwrap().status().as_u16(), 403);
    sqlx::query("UPDATE public.agents SET deleted_at=NULL WHERE id=$1").bind(agent).execute(&pool).await.unwrap();
    assert_eq!(select(agent, &owner_token).send().await.unwrap().status().as_u16(), 403);
    assert_eq!(select(agent, &peer_token).send().await.unwrap().status().as_u16(), 200);
    server.abort();
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)").bind(agents.iter().map(|(id, _)| *id).collect::<Vec<_>>())
        .execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM public.harnesses WHERE id=$1").bind(external).execute(&pool).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_harness_discovery_keeps_saved_credentials_on_their_endpoint() {
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    use crate::core::crypto::Encryption;

    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().max_connections(6).connect(&url).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await.unwrap(), "rust_test");
    let (editor_id, editor) = grant_user(&pool, &[EDIT]).await;
    let operator = grant(&pool, &[EDIT, MANAGE_ALL]).await;
    let viewer = grant(&pool, &[ACCESS]).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!("http://{}", provider.local_addr().unwrap());
    let observed = calls.clone();
    let revoke = pool.clone();
    let fake = Router::new()
        .route("/v1/models", get(move |headers: HeaderMap| {
            let count = observed.fetch_add(1, Ordering::SeqCst);
            let db = revoke.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-private");
                if count == 1 {
                    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1")
                        .bind(editor_id).execute(&db).await.unwrap();
                }
                Json(json!({"data":[{"id":" first "},{"id":"first"},{"id":"synthetic-private"},
                    {"id":"second"},{"id":"m".repeat(501)},null],"extra":"x".repeat(4*1024*1024)}))
            }
        }))
        .route("/redirect/models", get(|| async { axum::response::Redirect::temporary("/v1/models") }));
    let fake = tokio::spawn(async move { axum::serve(provider, fake).await.unwrap() });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/harnesses/catalog", listener.local_addr().unwrap());
    let encryption = Arc::new(Encryption::from_master_key(Some("synthetic 32 byte master for Harness probe"), false).unwrap());
    let server = routes().with_state(AppState {
        pool: pool.clone(), encryption: Some(encryption.clone()), secure_cookies: false, shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let address = format!("{upstream}/v1");
    let name = format!("Synthetic {}", Uuid::new_v4());
    let create = json!({"provider_code":"openai_messages","name":name,"token":"synthetic-private",
        "base_url":format!("{address}/"),"model":"private-deployment","enabled":true});
    assert_eq!(client.post(&base).bearer_auth(&viewer).json(&create).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let response = client.post(&base).bearer_auth(&editor).json(&create).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let text = response.text().await.unwrap();
    assert!(!text.contains("synthetic-private"));
    let entry: Value = serde_json::from_str(&text).unwrap();
    let id: Uuid = serde_json::from_value(entry["id"].clone()).unwrap();
    let secret: String = sqlx::query_scalar("SELECT api_token_encrypted FROM public.harnesses WHERE id=$1")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(encryption.decrypt(&secret).unwrap(), "synthetic-private");
    assert_eq!(client.post(&base).bearer_auth(&editor).json(&create).send().await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let probe = |body: Value| client.post(format!("{base}/probe")).bearer_auth(&editor).json(&body);
    let request = json!({"base_url":address,"harness_id":id});
    let models: Value = probe(request.clone()).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(models, json!({"ok":true,"base_url":address,"models":["first","second","m".repeat(501)]}));
    let redirect = format!("{upstream}/redirect");
    let swapped = probe(json!({"base_url":redirect,"harness_id":id})).send().await.unwrap();
    assert_eq!(swapped.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let redirected = probe(json!({"base_url":redirect,"token":"synthetic-private"})).send().await.unwrap();
    assert_eq!(redirected.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let change = json!({"name":name,"enabled":true,"base_url":address,"model":"second"});
    let update = |token: &str| client.put(format!("{base}/{id}")).bearer_auth(token).json(&change);
    assert_eq!(update(&editor).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    let changed: Value = update(&operator).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(changed["revision"], 2);
    assert_eq!(changed["token_configured"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(probe(request).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
    fake.abort();
    sqlx::query("DELETE FROM public.harnesses WHERE id=$1").bind(id).execute(&pool).await.unwrap();
}
