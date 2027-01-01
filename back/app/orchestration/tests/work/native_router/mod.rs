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
    app::inference::{transport::provider_transport, worker},
    core::{crypto::Encryption, params},
};

mod claude;
mod legacy_handoff;
mod explicit_exec;
mod explicit_plan;
mod force_terminate;
mod goal_admission;
mod management_reads;
mod openai;
mod plan;
mod plan_sequence;

/// Run the Work stack directly. Only the provenance changes between fixtures.
async fn start_agentic_work(
    pool: &PgPool,
    key: &Encryption,
    agent: i32,
    objective: &str,
    automatic: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let mut data = json!({"language":"en","_original_demand":objective,
        "execution_scope":native_create::draft_scope(id, objective, 1)});
    if automatic {
        data["calendar_trigger_id"] = json!(Uuid::new_v4());
    }
    let owner = sqlx::query_scalar(
        "INSERT INTO work(id,label,objective,objective_media_type,status,ai,cost,effort,
                          agent_id,requester_user_id,lease_owner,data)
         SELECT $1,'Synthetic Work',$2,'text/html','CREATE',$3,0,'standard',id,user_id,$4,$5
         FROM agents WHERE id=$6 RETURNING requester_user_id",
    )
    .bind(id)
    .bind(objective)
    .bind(automatic)
    .bind(native_text::WORKER)
    .bind(data)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let source = automatic.then_some(native_text::ScheduledSource::Automatic);
    native_text::launch_draft_in(pool, &mut tx, id, (owner, None), false, source, Some(key))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn terminal_work(client: &reqwest::Client, url: &str, bearer: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            let full = response(client.get(format!("{url}/full")).bearer_auth(bearer), StatusCode::OK).await;
            if matches!(full["status"].as_str(), Some("ERROR" | "SUCCESS")) {
                break full;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Work reached its durable terminal result")
}

async fn response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_http_run_uses_the_native_worker_and_updates_the_canonical_work() {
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
        .route("/v1/chat/completions", post(dispatcher_reply))
        .route("/v1/messages", post(executor_reply))
        .route("/v1/messages/count_tokens", post(|| async { Json(json!({"input_tokens":7})) }))
        .with_state(calls.clone());
    let upstream_work = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let fixture = Uuid::new_v4();
    let unique = fixture.simple();
    let (owner, owner_email) = user(&pool, &format!("native-work-owner-{fixture}"), "fr").await;
    let (other, other_email) = user(&pool, &format!("native-work-other-{fixture}"), "en").await;
    let editor = role(&pool, &format!("work-edit-{unique}")).await;
    let reader = role(&pool, &format!("work-read-{unique}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('WORK_EDIT','AGENT_API_ACCESS')
         UNION ALL SELECT $2,id FROM public.privileges WHERE code='WORK_ACCESS'",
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
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let executor: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls)
         VALUES($1,'anthropic-api',$2,$3,1) RETURNING id",
    )
    .bind(format!("Synthetic Work executor {fixture}"))
    .bind(&upstream_url)
    .bind(encryption.encrypt("synthetic-executor-provider-key"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls)
         VALUES($1,$2,1) RETURNING id",
    )
    .bind(format!("Synthetic Work provider {fixture}"))
    .bind(upstream_url)
    .fetch_one(&pool)
    .await
    .unwrap();
    let llm: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'fixture-work-model','Synthetic Work') RETURNING id",
    )
    .bind(executor)
    .bind(format!("work-model-{unique}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
         VALUES($1,'Synthetic Work',now(),now(),$2) RETURNING id",
    )
    .bind(format!("work-profile-{unique}"))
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
         VALUES($1,$2,$3,'Synthetic','Work','internal') RETURNING id",
    )
    .bind(format!("work-agent-{unique}"))
    .bind(owner)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await.unwrap();
    let base = format!("http://{}/api/work", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let api = routes()
            .merge(crate::app::inference::embedded_anthropic::routes())
            .merge(crate::app::agent::openai::routes())
            .merge(native_text::openai::routes().layer(axum::Extension(crate::bridge::n8n::execution_lookup())));
        axum::serve(
            listener,
            api.with_state(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        ).await.unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let owner_token = token(owner, &owner_email, editor, &signing_key);
    native_text::legacy_dispatch::tests::verify(&pool, owner, editor, agent, &encryption).await;
    let reader_token = token(owner, &owner_email, reader, &signing_key);
    let stranger_token = token(other, &other_email, editor, &signing_key);
    let objective = "<p>Answer the <strong>synthetic</strong> work.</p>";
    let body = json!({
        "label": "Synthetic Work",
        "objective": objective,
        "agent_id": agent,
        "forced_route": "EXEC",
        "forced_effort": "standard",
        "status": "CREATE",
        "paused": false,
    });
    let legacy = client
        .post(base.replace("/api/work", "/api/tasks"))
        .bearer_auth(&owner_token)
        .header("X-Editorial-Profile-Version", "1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(legacy.status(), StatusCode::NOT_FOUND);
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
    assert_eq!(work_counts(&pool, agent, &users).await, (0, 0, 0, 0));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let mut created = Vec::new();
    for label in ["Synthetic Work", "Synthetic Work to cancel"] {
        let mut payload = body.clone();
        payload["label"] = json!(label);
        let hold = label == "Synthetic Work to cancel";
        payload["paused"] = json!(hold);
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
        assert_eq!(draft["paused"], hold);
        if hold {
            assert_eq!(draft["data"]["pause_reasons"], json!(["user"]));
        }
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
                "source_work_id": id,
                "delivery_owner_work_id": id,
                "requirements": [{
                    "key": "demand",
                    "instruction": objective,
                    "source_reference": format!("galaris://work/{id}"),
                }],
                "grants": [],
            })
        );
        let lifecycle: (Option<String>, bool, bool, i32) = sqlx::query_as(
            "SELECT lease_owner, lease_token IS NULL, lease_expires_at IS NULL, attempt_count
             FROM public.work WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(lifecycle, (Some("rust-task-text".into()), true, true, 0));
        created.push(id);
    }
    let [work, stopped] = created.as_slice() else {
        panic!("expected two Work drafts")
    };
    let (work, stopped) = (*work, *stopped);
    assert!(!native_text::initial::claim(&pool, stopped, Some(&encryption)).await.unwrap());
    assert_eq!(work_counts(&pool, agent, &users).await, (2, 0, 0, 0));
    let url = format!("{base}/{work}");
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
    assert_eq!(draft["id"], json!(work));
    assert_eq!(draft["status"], "CREATE");
    assert_eq!(draft["data"]["language"], "fr");
    assert_eq!(
        draft["data"]["execution_scope"]["source_work_id"],
        json!(work)
    );
    let update = |revision: i64, token: &str| {
        client
            .put(&url)
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .header("X-Editorial-Profile-Version", "1")
            .body(json!({"expected_revision":revision,"label":"Synthetic edited Work"}).to_string())
    };
    let revision = draft["revision"].as_i64().unwrap();
    assert_eq!(
        update(revision, &reader_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update(revision, &stranger_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let edited = update(revision, &owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let edited: Value = serde_json::from_str(&edited.text().await.unwrap()).unwrap();
    assert_eq!(edited["label"], "Synthetic edited Work");
    assert_eq!(edited["objective"], objective);
    assert_eq!(edited["revision"], revision + 1);
    assert_eq!(
        update(revision, &owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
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
    assert_eq!(work_counts(&pool, agent, &users).await, (2, 0, 0, 0));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let pending = client
        .post(format!("{base}/{stopped}/resume"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(pending.status(), StatusCode::OK);
    let pending: Value = serde_json::from_str(&pending.text().await.unwrap()).unwrap();
    assert_eq!(pending["paused"], false);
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
    assert_eq!(work_counts(&pool, agent, &users).await, (2, 2, 1, 0));
    let cancelled = cancel(revision, &owner_token).send().await.unwrap();
    assert_eq!(cancelled.status(), StatusCode::OK);
    let cancelled: Value = serde_json::from_str(&cancelled.text().await.unwrap()).unwrap();
    assert_eq!(cancelled["outcome"], "ERROR");
    // Make cancellation before pickup deterministic for the embedded worker.
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT lease_token IS NOT NULL FROM public.work WHERE id=$1",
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

    sqlx::query("UPDATE public.llm_profiles SET text_standard_llm_id=NULL WHERE id=$1")
        .bind(profile).execute(&pool).await.unwrap();
    let missing = response(
        client.post(&run_url).bearer_auth(&owner_token).header("Accept-Language", "fr-FR"),
        StatusCode::CONFLICT,
    ).await;
    assert_eq!(missing["code"], "work_model_unconfigured");
    let detail = missing["detail"].as_str().unwrap();
    assert!(detail.contains("Texte standard") && detail.contains("Modèles utilisés"));
    assert!(!native_text::initial::claim(&pool, work, Some(&encryption)).await.unwrap());
    let held: (bool, String, i32) = sqlx::query_as(
        "SELECT paused,feedback,attempt_count FROM public.work WHERE id=$1"
    ).bind(work).fetch_one(&pool).await.unwrap();
    assert_eq!(held, (true, detail.to_owned(), 0));
    sqlx::query("UPDATE public.llm_profiles SET text_standard_llm_id=$2 WHERE id=$1")
        .bind(profile).bind(llm).execute(&pool).await.unwrap();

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
            let work: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            if matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break work;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome["outcome"], "SUCCESS", "{outcome:?}");
    assert_eq!(
        outcome["execution_result"]["result"],
        "Synthetic Work answer"
    );
    assert!(outcome.get("lease_token").is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_calls WHERE work_id=$1 AND status='completed'",
    )
    .bind(work)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    let costs = client
        .get(format!("{url}/costs"))
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let costs: Value = serde_json::from_str(&costs.text().await.unwrap()).unwrap();
    assert_eq!(costs["work_uri"], format!("galaris://work/{work}"));
    assert_eq!(costs["summary"]["calls"], 1);
    assert_eq!(costs["work_items_without_calls"], 0);
    assert_eq!(costs["restricted"], false);
    let stopped_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE work_id=$1")
            .bind(stopped)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stopped_calls, 0);

    let dispatcher: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'fixture-work-dispatch-model','Synthetic dispatcher',1000,2000) RETURNING id",
    )
    .bind(provider)
    .bind(format!("work-dispatcher-{unique}"))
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
    for (prompt, decision, status, model_sequence, route, effort) in [
        (
            "Answer the synthetic work.",
            Some("EXEC"),
            "SUCCESS",
            vec![dispatcher, llm],
            None,
            None,
        ),
        (
            "Answer the synthetic work.",
            Some("EXEC"),
            "SUCCESS",
            vec![dispatcher, llm],
            Some("EXEC"),
            None,
        ),
        (
            "Answer the synthetic work.",
            Some("EXEC"),
            "SUCCESS",
            vec![llm],
            None,
            Some("standard"),
        ),
        (
            "@standard Answer the synthetic work. « @plan »",
            Some("EXEC"),
            "SUCCESS",
            vec![llm],
            None,
            None,
        ),
        (
            "@plan @standard Answer the synthetic work.",
            Some("EXEC"),
            "SUCCESS",
            vec![llm],
            Some("EXEC"),
            None,
        ),
        (
            "Answer the synthetic work.",
            Some("EXEC"),
            "ERROR",
            vec![dispatcher],
            None,
            Some("high"),
        ),
        (
            "Synthetic work requiring a plan.",
            Some("PLAN"),
            "ERROR",
            vec![dispatcher],
            Some("EXEC"),
            None,
        ),
        (
            "Synthetic work requiring a plan.",
            Some("PLAN"),
            "ERROR",
            vec![dispatcher],
            None,
            None,
        ),
        (
            "Synthetic work with a malformed routing reply.",
            None,
            "ERROR",
            vec![dispatcher],
            None,
            None,
        ),
    ] {
        let payload = json!({
            "label":"Automatic synthetic Work", "objective":format!("<p>{prompt}</p>"), "agent_id":agent,
            "forced_route":route,"forced_effort":effort,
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
        assert_eq!(draft["forced_route"], json!(route));
        assert_eq!(draft["forced_effort"], json!(effort));
        // Exercise both the scheduled retry and an explicit pause/resume while parked.
        let constrained = model_sequence.len() == 2 && effort.is_none();
        let manual_resume = route.is_none();
        if constrained {
            sqlx::query("UPDATE public.params SET value='10' WHERE name='WORK_ROOT_MAX_TOKENS'")
                .execute(&pool)
                .await
                .unwrap();
        }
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
        let pause = if constrained {
            let parked = tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let state: (String, bool, i32) = sqlx::query_as(
                        "SELECT status::text,lease_token IS NULL AND next_attempt_at IS NOT NULL
                                AND data ? 'native_dispatch_wait',attempt_count FROM public.work WHERE id=$1",
                    ).bind(id).fetch_one(&pool).await.unwrap();
                    if state == ("DISPATCH".into(), true, 1) { break; }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }).await;
            let pause = if parked.is_ok() && manual_resume {
                Some(
                    client
                        .post(format!("{base}/{id}/pause"))
                        .bearer_auth(&owner_token)
                        .send()
                        .await,
                )
            } else {
                None
            };
            sqlx::query("UPDATE public.params SET value='0' WHERE name='WORK_ROOT_MAX_TOKENS'")
                .execute(&pool)
                .await
                .unwrap();
            parked.expect(
                "a capped Work must release its dispatch lease without losing its decision",
            );
            pause
        } else {
            None
        };
        if let Some(pause) = pause {
            let pause = pause.unwrap();
            assert_eq!(
                pause.status(),
                StatusCode::OK,
                "{}",
                pause.text().await.unwrap()
            );
            let budget = client
                .get(format!("{base}/{id}/budget"))
                .bearer_auth(&reader_token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            let budget: Value = serde_json::from_str(&budget.text().await.unwrap()).unwrap();
            assert_eq!(budget["active_phases"], 0);
            assert_eq!(budget["recorded_tokens"], 10);
            let resume = client
                .post(format!("{base}/{id}/resume"))
                .bearer_auth(&owner_token)
                .send()
                .await
                .unwrap();
            assert_eq!(
                resume.status(),
                StatusCode::OK,
                "{}",
                resume.text().await.unwrap()
            );
        }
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
                let work: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
                if matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break work;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        let Ok(result) = result else {
            let state: (String, bool, i32, bool, Option<String>) = sqlx::query_as(
                "SELECT status::text,paused,attempt_count,lease_token IS NOT NULL,last_error FROM public.work WHERE id=$1"
            ).bind(id).fetch_one(&pool).await.unwrap();
            panic!(
                "Work timed out for route={route:?}, effort={effort:?}, decision={decision:?}, state={state:?}"
            );
        };
        assert_eq!(result["status"], status, "{result}");
        if let Some(decision) = decision {
            assert_eq!(result["dispatch_result"]["decision"]["route"], decision);
        }
        let physical: Vec<(i32, String, Uuid)> = sqlx::query_as(
            "SELECT llm_id,purpose,work_attempt_id FROM public.llm_calls
             WHERE work_id=$1 ORDER BY started_at,id",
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
        if effort == Some("standard") || prompt.contains("@standard") {
            assert_eq!(result["forced_route"], json!(route));
            assert_eq!(result["forced_effort"], "standard");
            assert_eq!(physical[0].1, "agent.exec");
            assert_eq!(result["dispatch_result"]["decision_inference"], Value::Null);
            assert!((result["cost"].as_f64().unwrap() - 0.013).abs() < 1e-10);
            continue;
        }
        assert_eq!(physical[0].1, "agent.dispatch");
        if route.is_some() || effort.is_some() {
            let choices = result["dispatch_result"]["pipeline_policy"]["dispatch_choices"]
                .as_array()
                .unwrap();
            assert_eq!(choices.len(), 2);
            assert!(
                choices
                    .iter()
                    .all(|choice| route.is_none_or(|value| choice["route"] == value)
                        && effort.is_none_or(|value| choice["effort"] == value))
            );
        }
        if status == "SUCCESS" {
            assert_eq!(physical[1].1, "agent.exec");
            assert_ne!(physical[0].2, physical[1].2);
            assert!((result["cost"].as_f64().unwrap() - 0.026).abs() < 1e-10);
            assert_eq!(
                result["execution_result"]["result"],
                "Synthetic Work answer"
            );
        } else {
            assert_eq!(result["execution_result"]["success"], false);
        }
    }

    Box::pin(retry_historical(&pool, client, &base, agent, owner, &owner_token, &reader_token)).await;
    openai::verify(&pool, &base, owner, agent, &reader_token, &stranger_token,&encryption).await;
    legacy_handoff::verify(
        &pool, &base, agent, &owner_token, &reader_token, &encryption, (owner, editor),
    ).await;
    shutdown.cancel();
    llm_worker.await.unwrap();
    work_worker.await.unwrap();
    sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(executor).execute(&pool).await.unwrap();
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
    // Draft admission is independent of model availability. Preserve all references
    // and let the user clear the objective without retaining stale grants.
    let mut extended = body.clone();
    extended["forced_route"] = Value::Null;
    extended["forced_effort"] = json!(" HIGH ");
    extended["effort"] = json!("high");
    extended["paused"] = json!(true);
    extended["goal_id"] = Value::Null;
    extended["messages"] = json!([]);
    extended["data"] =
        json!({"note":"retained", "native_initial":{"user":0}, "_agent_run_checkpoint":{}});
    let refs = (0..1001)
        .map(|i| format!("docs://fixture/{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let long = format!("<p>{} {refs}</p>", "é".repeat(100_001));
    extended["objective"] = json!(long);
    let admitted = response(
        submit(&extended, Some(&owner_token), true),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(admitted["objective"], long);
    assert_eq!(admitted["data"]["note"], "retained");
    assert!(admitted["data"].get("native_initial").is_none());
    assert_eq!(admitted["forced_effort"], "high");
    assert_eq!(
        admitted["data"]["execution_scope"]["grants"]
            .as_array()
            .unwrap()
            .len(),
        1001
    );
    let id = admitted["id"].as_str().unwrap();
    let cleared = response(
        client
            .put(format!("{base}/{id}"))
            .bearer_auth(&owner_token)
            .header("X-Editorial-Profile-Version", "1")
            .json(&json!({"expected_revision":admitted["revision"],"objective":null})),
        StatusCode::OK,
    )
    .await;
    assert!(cleared["objective"].is_null());
    assert_eq!(cleared["data"]["execution_scope"]["grants"], json!([]));
    assert_eq!(cleared["data"]["_original_demand"], "<p>Synthetic Work</p>");
    server.abort();
    upstream_work.abort();
}

async fn work_counts(pool: &PgPool, agent: i32, users: &[i32]) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "WITH selected_work_items AS (
            SELECT id FROM public.work WHERE agent_id=$1 OR requester_user_id=ANY($2)
         )
         SELECT (SELECT count(*) FROM selected_work_items),
                (SELECT count(*) FROM public.work_attempts a JOIN selected_work_items t ON t.id=a.work_id),
                (SELECT count(*) FROM public.llm_inferences WHERE requester_user_id=ANY($2)),
                (SELECT count(*) FROM public.llm_calls c JOIN selected_work_items t ON t.id=c.work_id)",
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
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

async fn dispatcher_reply(
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let prompt = request["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert_eq!(request["temperature"], 0.0);
    assert_eq!(request["model"], "fixture-work-dispatch-model");
    {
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
            text if text.starts_with("Answer the synthetic explicit work. Delegate to ") => json!({
                "route":"EXEC", "effort":"standard", "organization":"direct", "language":"en",
            }),
            "Answer the synthetic work." | "Answer the synthetic explicit work in text." => json!({
                "route":"EXEC", "effort":"standard", "organization":"direct",
                "language":if prompt.contains("explicit") {"en"} else {"fr"},
            }),
            "Synthetic work requiring a plan." => json!({
                "route":"PLAN", "effort":"high", "organization":"direct", "language":"fr",
            }),
            "Synthetic work with a malformed routing reply." => json!({"organization":"direct"}),
            _ => panic!("unexpected dispatcher prompt {prompt:?}"),
        };
        let tool_call = json!({
            "id":"completion_fixture_dispatch", "object":"chat.completion.chunk", "created":1,
            "model":"fixture-work-dispatch-model", "choices":[{"index":0,"delta":{
                "role":"assistant", "tool_calls":[{"index":0,"id":"call_fixture","type":"function",
                    "function":{"name":tool["name"],"arguments":arguments.to_string()}}]
            },"finish_reason":null}]
        });
        let end = json!({
            "id":"completion_fixture_dispatch", "object":"chat.completion.chunk", "created":1,
            "model":"fixture-work-dispatch-model","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
        });
        (
            [(CONTENT_TYPE, "text/event-stream")],
            format!("data: {tool_call}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
        )
    }
}

async fn executor_reply(
    State(calls): State<Arc<AtomicUsize>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), "synthetic-executor-provider-key");
    assert_eq!(request["model"], "fixture-work-model");
    assert_eq!(request["stream"], true);
    let content = &request["messages"].as_array().unwrap().last().unwrap()["content"];
    let prompt = crate::app::inference::embedded_anthropic::fixture::prompt(content);
    if prompt.contains("Synthetic API") {
        assert!(!prompt.contains("galaris_process_context"));
        assert!(
            prompt.ends_with("Répondre à ce message : @standard Synthetic API <literal>"),
            "{prompt}"
        );
        if prompt.contains("Prior messages") {
            assert!(prompt.contains("Synthetic history @plan"), "{prompt}");
        }
    } else {
        assert!(
            matches!(
                prompt,
                "Answer the synthetic work."
                    | "@standard Answer the synthetic work. « @plan »"
                    | "@plan @standard Answer the synthetic work."
            ),
            "{prompt}"
        );
    }
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    claude::message(
        "fixture-work-model",
        turn as u64,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":"Synthetic Work answer"}),
        "end_turn",
        (7, 3),
    )
}

async fn retry_historical(
    pool: &PgPool, client: &reqwest::Client, base: &str, agent: i32, owner: i32,
    token: &str, reader: &str,
) {
    let old = json!({"driver_code":"internal","status":"interrupted",
        "data":{"version":5,"effects":[]}});
    for (route, automatic, history) in [
        (Some("EXEC"), false, json!({})),
        (None, false, json!({"agent_checkpoint": null})),
        (None, true, json!({"agent_checkpoint": old})),
        (Some("EXEC"), false, json!({"native_tools":{"effects":[
            {"policy":"read","rejected":false,"tool_name":"file_read"}
        ]}})),
    ] {
        let id = Uuid::new_v4();
        let objective = "<p>Answer the synthetic work.</p>";
        sqlx::query("INSERT INTO work(id,label,status,agent_id,requester_user_id,created_by,ai,cost,
                objective,objective_media_type,forced_route,forced_effort,attempt_count,last_error,data)
            VALUES($1,'Historical failure','ERROR',$2,$3,$3,$8,0.5,$4,'text/html',$5,$6,1,'Failed',$7)")
            .bind(id).bind(agent).bind(owner).bind(objective).bind(route).bind(route.map(|_| "standard"))
            .bind(json!({"language":"fr","_original_demand":objective,
                "_agent_run_checkpoint":history["agent_checkpoint"]})).bind(automatic)
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO work_attempts(id,work_id,attempt_number,phase,status,worker_id,
                lease_token,finished_at,data,error,cost)
            VALUES(gen_random_uuid(),$1,1,'DISPATCH','ERROR','historical',gen_random_uuid(),now(),$2,'Failed',0.5)")
            .bind(id).bind(&history).execute(pool).await.unwrap();
        let url = format!("{base}/{id}");
        let retry = |actor: &str| client.post(format!("{url}/retry")).bearer_auth(actor)
            .json(&json!({"expected_revision":1}));
        assert_eq!(retry(reader).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        if route.is_some() {
            sqlx::query("UPDATE work_attempts SET data='{\"native_pending_effect\":true}' WHERE work_id=$1")
                .bind(id).execute(pool).await.unwrap();
            assert_fresh_submission(pool, id, &json!(1)).await;
            sqlx::query("UPDATE work_attempts SET data=$2 WHERE work_id=$1")
                .bind(id).bind(json!({"native_tools":{"effects":[{"policy":"non_idempotent",
                    "rejected":false,"tool_name":"file_create"}]}})).execute(pool).await.unwrap();
            assert_fresh_submission(pool, id, &json!(1)).await;
            sqlx::query("UPDATE work_attempts SET data=$2 WHERE work_id=$1")
                .bind(id).bind(&history).execute(pool).await.unwrap();
        }
        response(retry(token), StatusCode::OK).await;
        assert_eq!(retry(token).send().await.unwrap().status(), StatusCode::CONFLICT);
        let work = terminal_work(client, &url, token).await;
        assert_eq!(work["status"], "SUCCESS", "{work}");
        assert_eq!(work["execution_result"]["result"], "Synthetic Work answer");
        assert!(work["cost"].as_f64().unwrap() > 0.5);
        let statuses: Vec<String> = sqlx::query_scalar(
            "SELECT status::text FROM work_attempts WHERE work_id=$1 ORDER BY attempt_number")
            .bind(id).fetch_all(pool).await.unwrap();
        assert_eq!(statuses, ["ERROR", "SUCCESS", "SUCCESS"]);
        let archived: Value = sqlx::query_scalar(
            "SELECT data FROM work_attempts WHERE work_id=$1 AND attempt_number=1")
            .bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(archived, history);
    }
}

// Exercise the new admission without committing another provider call or
// repeating a fixture's external write. The original journal stays immutable.
async fn assert_fresh_submission(pool: &PgPool, id: Uuid, revision: &Value) {
    let mut tx = pool.begin().await.unwrap();
    let (owner, previous): (i32, Value) = sqlx::query_as(
        "SELECT a.user_id,to_jsonb(w) FROM work w JOIN agents a ON a.id=w.agent_id
         WHERE w.id=$1 FOR NO KEY UPDATE OF w",
    ).bind(id).fetch_one(&mut *tx).await.unwrap();
    let scope = Scope { user: owner, global: false };
    let revision = revision.as_i64().unwrap() as i32;
    let (next, active) = Box::pin(native_text::retry::relaunch(
        pool, &mut tx, scope, None, id, revision, None,
    )).await.unwrap();
    assert_ne!(next, id);
    if active {
        native_control::force_terminate(&mut tx, scope, id, "Superseded by a new attempt.")
            .await.unwrap().unwrap();
    }
    let fresh: Value = sqlx::query_scalar("SELECT to_jsonb(w) FROM work w WHERE id=$1")
        .bind(next).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(fresh["status"], "CREATE");
    assert_eq!(fresh["attempt_count"], 0);
    assert_eq!(fresh["data"]["retry_of"], json!(id));
    assert_eq!(fresh["data"]["native_initial"]["user"], owner);
    assert_eq!(fresh["agent_id"], previous["agent_id"]);
    assert!(fresh["execution_result"].is_null());
    let original: Value = sqlx::query_scalar("SELECT to_jsonb(w) FROM work w WHERE id=$1")
        .bind(id).fetch_one(&mut *tx).await.unwrap();
    if active {
        assert_eq!(original["status"], "ERROR");
        assert!(original["lease_token"].is_null());
    } else {
        assert_eq!(original["status"], previous["status"]);
        assert_eq!(original["execution_result"], previous["execution_result"]);
        assert_eq!(original["cost"], previous["cost"]);
    }
    assert!(matches!(Box::pin(native_text::retry::relaunch(
        pool, &mut tx, scope, None, id, revision, None,
    )).await, Err(LaunchError::Conflict)));
    tx.rollback().await.unwrap();
}
