use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{http::header::CONTENT_TYPE, response::IntoResponse};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::json;
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::llm::{rig::provider_transport, worker},
    core::params::{self, crypto::Encryption},
};

mod claude;
mod explicit_exec;
mod explicit_plan;
mod plan;
mod plan_sequence;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_task_http_run_uses_the_native_worker_and_updates_the_canonical_task() {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(calls.clone());
    let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let fixture = Uuid::new_v4();
    let unique = fixture.simple();
    let (owner, owner_email) = user(&pool, &format!("native-task-owner-{fixture}"), "fr").await;
    let (other, other_email) = user(&pool, &format!("native-task-other-{fixture}"), "en").await;
    let editor = role(&pool, &format!("task-edit-{unique}")).await;
    let reader = role(&pool, &format!("task-read-{unique}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='TASK_EDIT'
         UNION ALL SELECT $2,id FROM public.privileges WHERE code='TASK_ACCESS'",
    )
    .bind(editor)
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
         VALUES($1,$2,true),($1,$3,false),($4,$2,true)",
    )
    .bind(owner)
    .bind(editor)
    .bind(reader)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls)
         VALUES($1,$2,1) RETURNING id",
    )
    .bind(format!("Synthetic Task provider {fixture}"))
    .bind(upstream_url)
    .fetch_one(&pool)
    .await
    .unwrap();
    let llm: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'fixture-task-model','Synthetic Task') RETURNING id",
    )
    .bind(provider)
    .bind(format!("task-model-{unique}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
         VALUES($1,'Synthetic Task',now(),now(),$2) RETURNING id",
    )
    .bind(format!("task-profile-{unique}"))
    .bind(llm)
    .fetch_one(&pool)
    .await
    .unwrap();
    let active_profile = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='llm_profile_id'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('llm_profile_id',$1)
         ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value",
    )
    .bind(profile.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver)
         VALUES($1,$2,$3,'Synthetic','Task','internal') RETURNING id",
    )
    .bind(format!("task-agent-{unique}"))
    .bind(owner)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/tasks", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let owner_token = token(owner, &owner_email, editor, &signing_key);
    let reader_token = token(owner, &owner_email, reader, &signing_key);
    let stranger_token = token(other, &other_email, editor, &signing_key);
    let objective = "<p>Answer the synthetic task.</p>";
    let body = json!({
        "label": "Synthetic Task",
        "objective": objective,
        "agent_id": agent,
        "forced_route": "EXEC",
        "forced_effort": "standard",
        "status": "CREATE",
        "paused": false,
    });
    let submit = |body: &Value, token: Option<&str>, editorial| {
        let mut request = client
            .post(&base)
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string());
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if editorial {
            request = request.header("X-Editorial-Profile-Version", "1");
        }
        request
    };
    let mut paused = body.clone();
    paused["paused"] = json!(true);
    let mut plan = body.clone();
    plan["forced_route"] = json!("PLAN");
    let mut resources = body.clone();
    resources["resource_uris"] = json!(["document://synthetic"]);
    for (payload, token, editorial, expected) in [
        (&body, None, true, StatusCode::UNAUTHORIZED),
        (
            &body,
            Some(reader_token.as_str()),
            true,
            StatusCode::FORBIDDEN,
        ),
        (
            &body,
            Some(stranger_token.as_str()),
            true,
            StatusCode::NOT_FOUND,
        ),
        (
            &body,
            Some(owner_token.as_str()),
            false,
            StatusCode::CONFLICT,
        ),
        (
            &paused,
            Some(owner_token.as_str()),
            true,
            StatusCode::CONFLICT,
        ),
        (
            &plan,
            Some(owner_token.as_str()),
            true,
            StatusCode::CONFLICT,
        ),
        (
            &resources,
            Some(owner_token.as_str()),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = submit(payload, token, editorial).send().await.unwrap();
        assert_eq!(
            response.status(),
            expected,
            "{}",
            response.text().await.unwrap()
        );
    }
    let users = [owner, other];
    assert_eq!(task_counts(&pool, agent, &users).await, (0, 0, 0, 0));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let mut created = Vec::new();
    for label in ["Synthetic Task", "Synthetic Task to cancel"] {
        let mut payload = body.clone();
        payload["label"] = json!(label);
        let response = submit(&payload, Some(&owner_token), true)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::CREATED,
            "{}",
            response.text().await.unwrap()
        );
        let draft: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        let id: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        assert_eq!(draft["label"], label);
        assert_eq!(draft["status"], "CREATE");
        assert_eq!(draft["objective"], objective);
        assert_eq!(draft["objective_media_type"], "text/html");
        assert_eq!(draft["requester_user_id"], owner);
        assert_eq!(draft["created_by"], owner);
        assert!(draft["dispatch_result"].is_null());
        assert!(draft["execution_result"].is_null());
        assert!(draft.get("lease_token").is_none());
        assert_eq!(draft["data"]["language"], "fr");
        assert_eq!(draft["data"]["_original_demand"], objective);
        assert_eq!(
            draft["data"]["execution_scope"],
            json!({
                "schema_version": "galaris.execution-scope/v1",
                "revision": 1,
                "source_task_id": id,
                "delivery_owner_task_id": id,
                "requirements": [{
                    "key": "demand",
                    "instruction": objective,
                    "source_reference": format!("galaris://task/{id}"),
                }],
                "grants": [],
            })
        );
        let lifecycle: (Option<String>, bool, bool, i32) = sqlx::query_as(
            "SELECT lease_owner, lease_token IS NULL, lease_expires_at IS NULL, attempt_count
             FROM public.tasks WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(lifecycle, (Some("rust-task-text".into()), true, true, 0));
        created.push(id);
    }
    let [task, stopped] = created.as_slice() else {
        panic!("expected two Task drafts")
    };
    let (task, stopped) = (*task, *stopped);
    assert_eq!(task_counts(&pool, agent, &users).await, (2, 0, 0, 0));
    let url = format!("{base}/{task}");
    let run_url = format!("{url}/run");
    let full_url = format!("{url}/full");
    let draft = client
        .get(&full_url)
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(draft.status(), StatusCode::OK);
    let draft: Value = serde_json::from_str(&draft.text().await.unwrap()).unwrap();
    assert_eq!(draft["id"], json!(task));
    assert_eq!(draft["status"], "CREATE");
    assert_eq!(draft["data"]["language"], "fr");
    assert_eq!(
        draft["data"]["execution_scope"]["source_task_id"],
        json!(task)
    );
    assert_eq!(
        client.post(&run_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .post(&run_url)
            .bearer_auth(&reader_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(&run_url)
            .bearer_auth(&stranger_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(task_counts(&pool, agent, &users).await, (2, 0, 0, 0));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let task_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let pending = client
        .post(format!("{base}/{stopped}/run"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(pending.status(), StatusCode::OK);
    let pending: Value = serde_json::from_str(&pending.text().await.unwrap()).unwrap();
    let revision = pending["revision"].as_i64().unwrap();
    let cancel_url = format!("{base}/{stopped}/cancel");
    let cancel = |revision, token| {
        client
            .post(&cancel_url)
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"expected_revision":revision}).to_string())
    };
    assert_eq!(
        cancel(revision, &reader_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        cancel(revision + 1, &owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(task_counts(&pool, agent, &users).await, (2, 2, 1, 0));
    let cancelled = cancel(revision, &owner_token).send().await.unwrap();
    assert_eq!(cancelled.status(), StatusCode::OK);
    let cancelled: Value = serde_json::from_str(&cancelled.text().await.unwrap()).unwrap();
    assert_eq!(cancelled["outcome"], "ERROR");
    tokio::time::timeout(Duration::from_secs(5), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT lease_token IS NOT NULL FROM public.tasks WHERE id=$1",
        )
        .bind(stopped)
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let stopped_full = client
        .get(format!("{base}/{stopped}/full"))
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(stopped_full.status(), StatusCode::OK);
    let stopped_full: Value = serde_json::from_str(&stopped_full.text().await.unwrap()).unwrap();
    assert_eq!(stopped_full["id"], json!(stopped));
    assert_eq!(stopped_full["outcome"], "ERROR");

    let first = client
        .post(&run_url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        first.status(),
        StatusCode::OK,
        "{}",
        first.text().await.unwrap()
    );
    let repeat = client
        .post(&run_url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(repeat.status(), StatusCode::OK);
    let llm_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = client
                .get(&full_url)
                .bearer_auth(&reader_token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let task: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            if matches!(task["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break task;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome["outcome"], "SUCCESS", "{outcome:?}");
    assert_eq!(
        outcome["execution_result"]["result"],
        "Synthetic Task answer"
    );
    assert!(outcome.get("lease_token").is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_calls WHERE task_id=$1 AND status='completed'",
    )
    .bind(task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    let stopped_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE task_id=$1")
            .bind(stopped)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stopped_calls, 0);

    let dispatcher: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'fixture-task-dispatch-model','Synthetic dispatcher',1000,2000) RETURNING id",
    )
    .bind(provider)
    .bind(format!("task-dispatcher-{unique}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.llm_profiles SET text_low_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(dispatcher)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE public.llms SET cost_per_input_token=1000,cost_per_output_token=2000 WHERE id=$1",
    )
    .bind(llm)
    .execute(&pool)
    .await
    .unwrap();
    for (prompt, decision, status, model_sequence) in [
        (
            "Answer the synthetic task.",
            Some("EXEC"),
            "SUCCESS",
            vec![dispatcher, llm],
        ),
        (
            "Synthetic task requiring a plan.",
            Some("PLAN"),
            "ERROR",
            vec![dispatcher],
        ),
        (
            "Synthetic task with a malformed routing reply.",
            None,
            "ERROR",
            vec![dispatcher],
        ),
    ] {
        let payload = json!({
            "label":"Automatic synthetic Task", "objective":format!("<p>{prompt}</p>"), "agent_id":agent,
        });
        let draft_response = submit(&payload, Some(&owner_token), true)
            .send()
            .await
            .unwrap();
        let response_status = draft_response.status();
        let draft_text = draft_response.text().await.unwrap();
        assert_eq!(response_status, StatusCode::CREATED, "{draft_text}");
        let draft: Value = serde_json::from_str(&draft_text).unwrap();
        let id: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        assert!(draft["forced_route"].is_null());
        assert!(draft["forced_effort"].is_null());
        let start = client
            .post(format!("{base}/{id}/run"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap();
        assert_eq!(
            start.status(),
            StatusCode::OK,
            "{}",
            start.text().await.unwrap()
        );
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let response = client
                    .get(format!("{base}/{id}/full"))
                    .bearer_auth(&reader_token)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::OK,
                    "{}",
                    response.text().await.unwrap()
                );
                let task: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
                if matches!(task["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break task;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(result["status"], status, "{result}");
        if let Some(decision) = decision {
            assert_eq!(result["dispatch_result"]["decision"]["route"], decision);
        }
        let physical: Vec<(i32, String, Uuid)> = sqlx::query_as(
            "SELECT llm_id,purpose,task_attempt_id FROM public.llm_calls
             WHERE task_id=$1 ORDER BY started_at,id",
        )
        .bind(id)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            physical
                .iter()
                .map(|(model, _, _)| *model)
                .collect::<Vec<_>>(),
            model_sequence
        );
        assert_eq!(physical[0].1, "agent.dispatch");
        if status == "SUCCESS" {
            assert_eq!(physical[1].1, "agent.exec");
            assert_ne!(physical[0].2, physical[1].2);
            assert!((result["cost"].as_f64().unwrap() - 0.026).abs() < 1e-10);
            assert_eq!(
                result["execution_result"]["result"],
                "Synthetic Task answer"
            );
        } else {
            assert_eq!(result["execution_result"]["success"], false);
        }
    }

    shutdown.cancel();
    llm_worker.await.unwrap();
    task_worker.await.unwrap();
    match active_profile {
        Some(value) => {
            sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id'")
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        }
        None => {
            sqlx::query("DELETE FROM public.params WHERE name='llm_profile_id'")
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    server.abort();
    upstream_task.abort();
}

async fn task_counts(pool: &PgPool, agent: i32, users: &[i32]) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "WITH selected_tasks AS (
            SELECT id FROM public.tasks WHERE agent_id=$1 OR requester_user_id=ANY($2)
         )
         SELECT (SELECT count(*) FROM selected_tasks),
                (SELECT count(*) FROM public.task_attempts a JOIN selected_tasks t ON t.id=a.task_id),
                (SELECT count(*) FROM public.llm_inferences WHERE requester_user_id=ANY($2)),
                (SELECT count(*) FROM public.llm_calls c JOIN selected_tasks t ON t.id=c.task_id)",
    )
    .bind(agent)
    .bind(users)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn user(pool: &PgPool, label: &str, language: &str) -> (i32, String) {
    let email = format!("{label}@example.invalid");
    let id = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active,language)
         VALUES($1,'synthetic',true,$2) RETURNING id",
    )
    .bind(&email)
    .bind(language)
    .fetch_one(pool)
    .await
    .unwrap();
    (id, email)
}

async fn role(pool: &PgPool, label: &str) -> i32 {
    sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(label)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn token(user: i32, email: &str, role: i32, key: &str) -> String {
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()),
    )
    .unwrap()
}

async fn model(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let prompt = request["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert_eq!(request["temperature"], 0.0);
    if request["model"] == "fixture-task-dispatch-model" {
        let tools = request["tools"].as_array().expect("dispatcher result tool");
        assert_eq!(tools.len(), 1);
        let tool = &tools[0]["function"];
        assert!(
            tool["parameters"]["required"]
                .as_array()
                .unwrap()
                .contains(&json!("route"))
        );
        let arguments = match prompt {
            "Answer the synthetic task." => json!({
                "route":"EXEC", "effort":"standard", "organization":"direct", "language":"fr",
            }),
            "Synthetic task requiring a plan." => json!({
                "route":"PLAN", "effort":"high", "organization":"direct", "language":"fr",
            }),
            "Synthetic task with a malformed routing reply." => json!({"organization":"direct"}),
            _ => panic!("unexpected dispatcher prompt {prompt:?}"),
        };
        let tool_call = json!({
            "id":"completion_fixture_dispatch", "object":"chat.completion.chunk", "created":1,
            "model":"fixture-task-dispatch-model", "choices":[{"index":0,"delta":{
                "role":"assistant", "tool_calls":[{"index":0,"id":"call_fixture","type":"function",
                    "function":{"name":tool["name"],"arguments":arguments.to_string()}}]
            },"finish_reason":null}]
        });
        let end = json!({
            "id":"completion_fixture_dispatch", "object":"chat.completion.chunk", "created":1,
            "model":"fixture-task-dispatch-model","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
        });
        return (
            [(CONTENT_TYPE, "text/event-stream")],
            format!("data: {tool_call}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
        );
    }
    assert_eq!(request["model"], "fixture-task-model");
    assert_eq!(prompt, "Answer the synthetic task.");
    calls.fetch_add(1, Ordering::SeqCst);
    let text = json!({
        "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
        "model":"fixture-task-model","choices":[{"index":0,"delta":{
            "role":"assistant","content":"Synthetic Task answer"
        },"finish_reason":null}]
    });
    let end = json!({
        "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
        "model":"fixture-task-model","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {text}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}
