use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::llm::rig::provider_transport;

mod standalone_cancel;
mod standalone_start;

pub(in crate::app::lab) async fn compact_planner_call(
    db: &mut sqlx::PgConnection,
    source: Uuid,
    system: &str,
    prompt: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    compact_call(
        db, source, "agent.planning", system, prompt,
        json!({"result":"","structured_output":{"clarification_questions":["Which month?"]}}),
    )
    .await
}

/// Keep the same physical call and grants while replacing its inline trace
/// with the request and response references of a settled call.
pub(in crate::app::lab) async fn compact_call(
    db: &mut sqlx::PgConnection,
    source: Uuid,
    purpose: &str,
    system: &str,
    prompt: &str,
    answer: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    use crate::app::llm::store::{compact_request, files};
    let run = Uuid::new_v4();
    let mut request = json!({
        "purpose":purpose,"prompt":prompt,"system_prompt":system,
        "history":[{"role":"user","content":"Private context"}]
    });
    request["run_file"] = files::write_input(run, &request).await?["run_file"].take();
    let input = compact_request(&request);
    let answer = files::write_blob(run, &answer).await?;
    sqlx::query(
        "WITH operation AS (
            INSERT INTO llm_inferences(id,request,status,generation,event_sequence,created_at)
            VALUES ($1,$2,'completed',1,2,now()) RETURNING id
         ), attempt AS (
            INSERT INTO llm_inference_attempts(id,inference_id,number,status,completed_at,final_sequence,result)
            SELECT gen_random_uuid(),id,1,'completed',now(),1,'{}' FROM operation RETURNING id
         )
         UPDATE llm_calls SET inference_attempt_id=attempt.id,purpose=$4,
              prompt='',system_prompt='',response_text='',tool_calls='[]',reasoning=''
         FROM attempt WHERE llm_calls.id=$3",
    ).bind(run).bind(&input).bind(source).bind(purpose).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO llm_call_events(id,call_id,sequence,inference_id,inference_sequence,payload,created_at)
         VALUES(gen_random_uuid(),$1,1,$2,1,$3,now()),(gen_random_uuid(),$1,2,$2,2,$4,now())",
    ).bind(source).bind(run)
    .bind(json!({"kind":"request","request":input}))
    .bind(json!({"kind":"result","result":{"success":true,"content_ref":answer,
          "metadata":{"llm_call_id":source}}}))
    .execute(db).await?;
    Ok(run)
}

pub(crate) async fn reader(pool: &PgPool, privilege: &str) -> (String, i32) {
    let key = Uuid::new_v4().simple().to_string();
    let token = format!("ut_fixture-{key}");
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("lab-{key}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar(
        "INSERT INTO roles(code, display_name) VALUES($1, 'Synthetic Lab test') RETURNING id",
    )
    .bind(format!("lab-{key}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let grant = sqlx::query(
        "INSERT INTO role_privileges (role_id, privilege_id)
         SELECT $1, id FROM privileges WHERE code = $2",
    )
    .bind(role)
    .bind(privilege)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(grant.rows_affected(), 1);
    let assignment: i32 = sqlx::query_scalar(
        "INSERT INTO assignments (user_id, role_id, is_default) VALUES ($1, $2, true) RETURNING id",
    )
    .bind(user)
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO user_tokens(user_id, token_encrypted, token_hash, enabled)
         VALUES ($1, 'synthetic', $2, true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (token, assignment)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_judge_repeatability_checks_live_rights_and_reads_only_historical_evidence() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let (reader, reader_assignment) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
    let (editor, _) = self::reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let (dispatcher, _) = self::reader(&pool, "DISPATCHER_EVALUATION_ACCESS").await;
    let (work_reader, _) = self::reader(&pool, "WORK_EXECUTOR_EVALUATION_ACCESS").await;
    let dataset = Uuid::new_v4();
    let run = Uuid::new_v4();
    let saved = Uuid::new_v4();
    let missing = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets (id, mechanism, name) VALUES ($1, 'planner', $2)",
    )
    .bind(dataset)
    .bind(format!("Synthetic repeatability {dataset}"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO lab_evaluation_runs (id, dataset_id, status) VALUES ($1, $2, 'completed')",
    )
    .bind(run)
    .bind(dataset)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO lab_evaluation_run_cases
         (id, run_id, case_snapshot, actual_output, score_details, score_percent)
         VALUES ($1, $2, $3, $4, $5, 999), ($6, $2, $7, NULL, $5, NULL)",
    )
    .bind(saved)
    .bind(run)
    .bind(json!({"input_data": {"variable_value": "Synthetic summary"}, "expected_output": {}}))
    .bind(json!({"text": "Hidden candidate body"}))
    .bind(json!({"candidate_status": "completed"}))
    .bind(missing)
    .bind(json!({"input_data": {"variable_value": "Unjudged synthetic input"}, "expected_output": {}}))
    .execute(&pool)
    .await
    .unwrap();
    let config = json!({
        "model": {"code": "synthetic-judge", "binding": "synthetic-model-binding"},
        "rubric": {"version": "synthetic/v1", "critical_failure_cap_percent":40, "dimensions": [{"code": "grounding", "weight_percent": 100,"label":"Synthetic","criteria":"Test"}]},
        "pass_threshold": 75,
        "reasoning_effort": null,
    });
    for (sequence, score, verdict) in [(1_i32, 0.0_f64, "fail"), (2, 100.0, "pass")] {
        let campaign = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO lab_judgment_campaigns (id, run_id, sequence, configuration)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(campaign)
        .bind(run)
        .bind(sequence)
        .bind(&config)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO lab_judgment_results (id, campaign_id, result_id, status, verdict, score_percent, output)
             VALUES ($1, $2, $3, 'completed', $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(campaign)
        .bind(saved)
        .bind(verdict)
        .bind(score)
        .bind(json!({"rubric_version": "synthetic/v1", "explanation": "Hidden judge prose"}))
        .execute(&pool)
        .await
        .unwrap();
    }
    let (endpoint, shutdown, task) = serve(&pool).await;
    let planner_url = format!("{endpoint}/planner/runs/{run}/judge-repeatability");
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    assert_eq!(
        client.get(&planner_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&planner_url)
            .bearer_auth(&dispatcher)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
    );
    assert_eq!(
        client
            .get(format!(
                "{endpoint}/dispatcher/runs/{run}/judge-repeatability"
            ))
            .bearer_auth(&dispatcher)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND,
    );
    for token in [&reader, &editor] {
        let response = client
            .get(&planner_url)
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.text().await.unwrap();
        assert!(!body.contains("Hidden candidate body"));
        assert!(!body.contains("Hidden judge prose"));
        let report: Value = serde_json::from_str(&body).unwrap();
        let group = &report["groups"][0];
        assert_eq!(report["method"], "fixed-output-judge-repeatability/v1");
        assert_eq!(report["run_id"], run.to_string());
        assert_eq!(report["groups"].as_array().unwrap().len(), 1);
        assert_eq!(group["configuration"], config);
        assert_eq!(
            group["configuration_digest"],
            "fb5e7d1453fd9355673b6233122f293dcdde8219dd049a5a0925cb0a1dd629a9"
        );
        assert_eq!(group["outputs"], 2);
        assert_eq!(group["expected_judgments"], 4);
        assert_eq!(group["recorded_judgments"], 2);
        assert_eq!(group["missing_judgments"], 2);
        assert_eq!(group["repeated_outputs"], 1);
        assert_eq!(group["absolute_score_difference"]["mean"], 100.0);
        assert_eq!(group["verdict_disagreement_percent"]["mean"], 100.0);
        assert!(group["absolute_score_difference"]["upper"].is_null());
    }
    let review_url = format!("{endpoint}/planner/runs/{run}/human-review");
    let queue = client
        .get(&review_url)
        .bearer_auth(&editor)
        .send()
        .await
        .unwrap();
    let before: Value = serde_json::from_str(&queue.text().await.unwrap()).unwrap();
    assert_eq!(before["items"].as_array().unwrap().len(), 1);
    assert!(before["items"][0]["judge"].is_null());
    let body = json!({"result_id":saved,"campaign_id":before["campaign_id"],"dimensions":[
        {"code":"grounding","score_percent":90,"assessment":"Synthetic"}
    ],"critical_failures":["Synthetic failure"],"explanation":"Synthetic explanation"});
    let post = |token: &str| {
        client
            .post(&review_url)
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
    };
    assert_eq!(post(&reader).await.unwrap().status(), StatusCode::FORBIDDEN);
    let (a, b) = tokio::join!(post(&editor), post(&editor));
    let mut statuses = [a.unwrap().status(), b.unwrap().status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY]);
    for (token, has_review) in [(&editor, true), (&reader, false)] {
        let response = client
            .get(&review_url)
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        let queue: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        if has_review {
            assert_eq!(queue["items"][0]["human_score"], 40.0);
            assert_eq!(queue["items"][0]["judge"]["verdict"], "pass");
            assert_eq!(queue["calibration"]["false_passes"], 1);
        } else {
            assert_eq!(queue, before);
        }
    }
    sqlx::query("UPDATE assignments SET deleted_at = now() WHERE id = $1")
        .bind(reader_assignment)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(&planner_url)
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let latest_score: f64 =
        sqlx::query_scalar("SELECT score_percent FROM lab_evaluation_run_cases WHERE id = $1")
            .bind(saved)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(latest_score, 999.0);

    // Both names for the existing Lab resolve historical data under the one
    // Work Executor privilege pair, without granting another Lab's editor access.
    sqlx::query("UPDATE lab_evaluation_datasets SET mechanism = 'task_executor' WHERE id = $1")
        .bind(dataset)
        .execute(&pool)
        .await
        .unwrap();
    for mechanism in ["work_executor", "task_executor"] {
        let url = format!("{endpoint}/{mechanism}/runs/{run}/judge-repeatability");
        assert_eq!(
            client
                .get(&url)
                .bearer_auth(&editor)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN,
        );
        assert_eq!(
            client
                .get(url)
                .bearer_auth(&work_reader)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
        );
    }

    shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_work_follows_agent_ownership_without_copying_work() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "EVALUATION_EDIT").await;
    let (other, second) = reader(&pool, "EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "EVALUATION_ACCESS").await;
    let id = Uuid::new_v4();
    let agent:i32=sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Synthetic Lab','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT a.user_id,t.id,$2,'Synthetic','Lab' FROM assignments a CROSS JOIN title t WHERE a.id=$1 RETURNING id")
         .bind(assignment).bind(format!("lab-{}",id.simple())).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO work(id,label,agent_id,status,ai,cost) VALUES($1,'Initial',$2,'EXEC',true,0)",
    )
    .bind(id)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();

    let (endpoint, shutdown, task) = serve(&pool).await;
    let candidates = format!("{endpoint}/dispatcher/candidates");
    let endpoint = format!("{endpoint}/work");
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for (token, status) in [
        (&viewer, StatusCode::FORBIDDEN),
        (&other, StatusCode::NOT_FOUND),
        (&editor, StatusCode::CREATED),
        (&editor, StatusCode::CREATED),
    ] {
        assert_eq!(
            client
                .post(&endpoint)
                .bearer_auth(token)
                .header("Content-Type", "application/json")
                .body(json!({"work_id":id}).to_string())
                .send()
                .await
                .unwrap()
                .status(),
            status
        );
    }
    // Lab work access alone must not disclose dispatcher candidates.
    assert_eq!(
        client
            .get(&candidates)
            .bearer_auth(&editor)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO role_privileges (role_id, privilege_id)
         SELECT a.role_id, p.id FROM assignments a CROSS JOIN privileges p
         WHERE a.id IN ($1, $2) AND p.code='DISPATCHER_EVALUATION_ACCESS'",
    )
    .bind(assignment)
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        client
            .get(format!("{candidates}?limit=501"))
            .bearer_auth(&editor)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = client
        .get(&candidates)
        .bearer_auth(&editor)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let rows: Vec<Value> = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert!(rows.is_empty());

    sqlx::query(
        "UPDATE work SET label='Revised', objective='<p>Investigate</p>',
             dispatch_result='{}'::jsonb WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE agents SET user_id=(SELECT user_id FROM assignments WHERE id=$1) WHERE id=$2",
    )
    .bind(second)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    for (token, visible) in [(&editor, false), (&other, true)] {
        let response = client
            .get(format!("{candidates}?search=%20investigate%20&limit=1"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let rows: Vec<Value> = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        if visible {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["work_id"], json!(id));
            assert_eq!(rows[0]["objective"], "<p>Investigate</p>");
            assert_eq!(rows[0]["agent_name"], "Synthetic Lab");
            assert!(rows[0].get("dispatch_result").is_none());
            assert!(rows[0].get("feedback").is_none());
        } else {
            assert!(rows.is_empty());
        }
        let response = client
            .get(&endpoint)
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut rows: Vec<Value> = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        rows.retain(|row| row["work_id"] == json!(id));
        assert_eq!(rows.len(), 1);
        if visible {
            assert_eq!(rows[0]["work"]["label"], "Revised");
        } else {
            assert!(rows[0]["work"].is_null());
        }
        assert_eq!(
            client
                .delete(format!("{endpoint}/{id}"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            if visible {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::NOT_FOUND
            }
        );
    }
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM work WHERE id=$1 AND deleted_at IS NULL) AND NOT EXISTS(SELECT FROM lab_work_items WHERE work_id=$1)").bind(id).fetch_one(&pool).await.unwrap());
    shutdown.cancel();
    task.await.unwrap();
}

pub(crate) async fn serve(pool: &PgPool) -> (String, CancellationToken, tokio::task::JoinHandle<()>) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    serve_app(pool, routes(true)).await
}

async fn serve_app(
    pool: &PgPool,
    app: Router<AppState>,
) -> (String, CancellationToken, tokio::task::JoinHandle<()>) {
    serve_with_key(pool, app, None).await
}

pub(in crate::app::lab) async fn serve_inference(
    pool: &PgPool,
) -> (String, CancellationToken, tokio::task::JoinHandle<()>) {
    let key = crate::core::params::crypto::Encryption::from_master_key(
        Some("synthetic Lab generation test key"), false,
    ).unwrap();
    serve_with_key(pool, routes(true), Some(std::sync::Arc::new(key))).await
}

async fn serve_with_key(
    pool: &PgPool,
    app: Router<AppState>,
    encryption: Option<std::sync::Arc<crate::core::params::crypto::Encryption>>,
) -> (String, CancellationToken, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/api/evaluation", listener.local_addr().unwrap());
    let shutdown = CancellationToken::new();
    let task = tokio::spawn({
        let state = AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption,
            shutdown: shutdown.clone(),
        };
        let stop = shutdown.clone();
        async move {
            axum::serve(listener, app.with_state(state))
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        }
    });
    (endpoint, shutdown, task)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_datasets_isolate_mechanisms_and_retain_run_evidence() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (editor, _) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
    let (dispatcher, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let dataset = Uuid::new_v4();
    let case = Uuid::new_v4();
    let run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name,configuration)
                   VALUES($1,'planner',$3,$2)",
    )
    .bind(dataset)
    .bind(json!({"system_prompt":"Frozen prompt"}))
    .bind(format!("Synthetic archive {dataset}"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness,deleted_at)
          VALUES ($1,$2,'Original',true,'ready',NULL),(gen_random_uuid(),$2,'Draft',true,'draft',NULL),
             (gen_random_uuid(),$2,'Inactive',false,'ready',NULL),(gen_random_uuid(),$2,'Retired',true,'ready',now())")
        .bind(case).bind(dataset).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO lab_evaluation_runs(id,dataset_id,status) VALUES($1,$2,'completed')")
        .bind(run)
        .bind(dataset)
        .execute(&pool)
        .await
        .unwrap();
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let datasets = format!("{endpoint}/planner/datasets");
    let cases = format!("{datasets}/{dataset}/cases");
    let draft: Uuid = sqlx::query_scalar(
        "WITH parent AS (INSERT INTO lab_evaluation_datasets(id,mechanism,name)
         VALUES(gen_random_uuid(),'dispatcher',$1) RETURNING id)
         INSERT INTO lab_evaluation_cases(id,dataset_id,name,readiness)
         SELECT gen_random_uuid(),id,'Initial','draft' FROM parent RETURNING id",
    )
    .bind(format!("Synthetic routing {dataset}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let changes = json!({"revision":1,"input_data":{"variable_value":"Synthetic request"},
        "expected_output":{"route":"PLAN","effort":"standard"},"categories":["incident","nominal","incident"]});
    let save = |id: Uuid, token: &str, data: &Value| {
        client
            .patch(format!("{endpoint}/dispatcher/cases/{id}"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(data.to_string())
            .send()
    };
    assert_eq!(
        save(case, &dispatcher, &changes).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        save(draft, &editor, &changes).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut invalid = changes.clone();
    invalid["expected_output"]["route"] = json!("UNKNOWN");
    assert_eq!(
        save(draft, &dispatcher, &invalid).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (a, b) = tokio::join!(
        save(draft, &dispatcher, &changes),
        save(draft, &dispatcher, &changes)
    );
    let mut replies = [a.unwrap(), b.unwrap()];
    replies.sort_by_key(|r| r.status());
    let [accepted, stale] = replies;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(accepted.status(), StatusCode::OK);
    let saved: Value = serde_json::from_str(&accepted.text().await.unwrap()).unwrap();
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["readiness"], "ready");
    assert_eq!(saved["expected_output"]["language"], "en");
    assert_eq!(saved["categories"], json!(["incident", "nominal"]));
    let edit_plan = |token: &str, data: &Value| {
        client
            .patch(format!("{endpoint}/planner/cases/{case}"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(data.to_string())
            .send()
    };
    let mut plan = json!({
        "revision":1,"name":" Updated ","categories":["security"],
        "input_data":{"variable_value":"Synthetic objective"},
        "expected_output":{"brief":{"objective":"Deliver sample"},
            "steps":[{"objective":"Write example","label":"Write","tools":["file_create"]}]}
    });
    for token in [&viewer, &dispatcher] {
        assert_eq!(
            edit_plan(token, &plan).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let mut repeated = plan.clone();
    repeated["expected_output"]["steps"][0]["item_count"] = json!(2);
    assert_eq!(
        edit_plan(&editor, &repeated).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let accepted = edit_plan(&editor, &plan).await.unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
    let updated: Value = serde_json::from_str(&accepted.text().await.unwrap()).unwrap();
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["name"], "Updated");
    let step = &updated["expected_output"]["steps"][0];
    assert_eq!(step["effort"], "standard");
    assert_eq!(step["item_count"], 1);
    assert_eq!(step["artifact_policy"], "intermediate");
    assert_eq!(step["delivery_policy"], "forbidden");
    plan["revision"] = json!(2);
    plan.as_object_mut().unwrap().remove("categories");
    let unchanged = edit_plan(&editor, &plan).await.unwrap();
    assert_eq!(unchanged.status(), StatusCode::OK);
    let same: Value = serde_json::from_str(&unchanged.text().await.unwrap()).unwrap();
    assert_eq!(same["categories"], json!(["security"]));
    assert_eq!(same["revision"], 2);
    let read = client
        .get(&datasets)
        .bearer_auth(&viewer)
        .send()
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::OK);
    let list: Vec<Value> = serde_json::from_str(&read.text().await.unwrap()).unwrap();
    let item = list.iter().find(|row| row["id"] == json!(dataset)).unwrap();
    assert_eq!(item["case_count"], 3);
    assert_eq!(item["ready_case_count"], 1);
    assert_eq!(item["configuration"]["system_prompt"], "Frozen prompt");
    for (method, path, token, expected) in [
        ("GET", cases.clone(), &dispatcher, StatusCode::FORBIDDEN),
        (
            "GET",
            format!("{endpoint}/dispatcher/datasets/{dataset}/cases"),
            &dispatcher,
            StatusCode::NOT_FOUND,
        ),
        (
            "DELETE",
            format!("{endpoint}/dispatcher/datasets/{dataset}"),
            &dispatcher,
            StatusCode::NOT_FOUND,
        ),
        (
            "DELETE",
            format!("{datasets}/{dataset}"),
            &viewer,
            StatusCode::FORBIDDEN,
        ),
        (
            "POST",
            format!("{endpoint}/dispatcher/cases/{case}/duplicate"),
            &dispatcher,
            StatusCode::NOT_FOUND,
        ),
        (
            "DELETE",
            format!("{endpoint}/dispatcher/cases/{case}"),
            &dispatcher,
            StatusCode::NOT_FOUND,
        ),
    ] {
        let request = match method {
            "GET" => client.get(path),
            "POST" => client.post(path),
            _ => client.delete(path),
        };
        assert_eq!(
            request.bearer_auth(token).send().await.unwrap().status(),
            expected
        );
    }
    let copy = client
        .post(format!("{endpoint}/planner/cases/{case}/duplicate"))
        .bearer_auth(&editor)
        .send()
        .await
        .unwrap();
    assert_eq!(copy.status(), StatusCode::CREATED);
    let copy: Value = serde_json::from_str(&copy.text().await.unwrap()).unwrap();
    assert_eq!(copy["derived_from_case_id"], json!(case));
    let copied = copy["id"].as_str().unwrap();
    let response = client
        .get(&cases)
        .bearer_auth(&viewer)
        .send()
        .await
        .unwrap();
    let listed: Vec<Value> = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(listed.len(), 4);
    assert!(listed.contains(&copy));
    assert!(listed.contains(&updated));

    // Archive races with the commit of a new evaluation. The run is invisible
    // when DELETE starts, but must be visible once the dataset lock is granted.
    let active = Uuid::new_v4();
    let mut admission = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM lab_evaluation_datasets WHERE id=$1 FOR SHARE",
    )
    .bind(dataset)
    .fetch_one(&mut *admission)
    .await
    .unwrap();
    sqlx::query("INSERT INTO lab_evaluation_runs(id,dataset_id,status) VALUES($1,$2,'queued')")
        .bind(active)
        .bind(dataset)
        .execute(&mut *admission)
        .await
        .unwrap();
    let commit = async {
        use std::time::Duration;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity
                 WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("dataset archive should wait for admission");
        admission.commit().await.unwrap();
    };
    let archive = || client.delete(format!("{datasets}/{dataset}")).bearer_auth(&editor).send();
    let (response, ()) = tokio::join!(archive(), commit);
    assert_eq!(response.unwrap().status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE lab_evaluation_runs SET status='running' WHERE id=$1")
        .bind(active)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(archive().await.unwrap().status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE lab_evaluation_runs SET status='cancelled' WHERE id=$1")
        .bind(active)
        .execute(&pool)
        .await
        .unwrap();
    for path in [
        format!("{endpoint}/planner/cases/{copied}"),
        format!("{datasets}/{dataset}"),
    ] {
        for expected in [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND] {
            assert_eq!(
                client
                    .delete(&path)
                    .bearer_auth(&editor)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                expected
            );
        }
    }
    assert_eq!(
        client
            .get(cases)
            .bearer_auth(&viewer)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER(WHERE deleted_at IS NULL),
                count(*) FILTER(WHERE revision=CASE WHEN id=$2 THEN 3 ELSE 2 END
                                AND deleted_by IS NOT NULL),
                count(*) FILTER(WHERE revision=1 AND deleted_by IS NULL)
         FROM lab_evaluation_cases WHERE dataset_id=$1",
    )
    .bind(dataset)
    .bind(case)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 4, 1));
    let status: String = sqlx::query_scalar("SELECT status FROM lab_evaluation_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "completed");
    shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_source_candidates_obey_mechanism_and_agent_scope() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (reader_token, assignment) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_ACCESS").await;
    let (other, _) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_EDIT").await;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Lab source','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT a.user_id,t.id,$2,'Lab','Source'
         FROM assignments a CROSS JOIN title t WHERE a.id=$1 RETURNING id",
    )
    .bind(assignment)
    .bind(format!("lab-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let message = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,
            direction,room_id,user_id,text,deleted_at) VALUES
         ($1,$2,'internal','origin','inbound','garden','guest','First   prompt',NULL),
         (gen_random_uuid(),$2,'internal','reply','outbound','garden',NULL,'Answer',NULL),
         (gen_random_uuid(),$2,'internal','empty','inbound','garden','guest',' ',NULL),
         (gen_random_uuid(),$2,'internal','deleted','inbound','garden','guest','Hidden',now())",
    )
    .bind(message)
    .bind(connection)
    .execute(&pool)
    .await
    .unwrap();
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let get = async |path: &str, token: &str, expected: StatusCode| {
        let response = client
            .get(format!("{endpoint}/{path}"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{path}");
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    let agents = "topic-classification/message-agents";
    let people = format!("topic-classification/message-people?agent_id={agent}");
    let candidates = "topic_classification/candidates?search=ORIGIN";
    let memory = "memory_extraction/candidates";
    assert_eq!(get(agents, &other, StatusCode::OK).await, json!([]));
    get(&people, &other, StatusCode::NOT_FOUND).await;
    assert_eq!(get(candidates, &other, StatusCode::OK).await, json!([]));
    get(memory, &reader_token, StatusCode::FORBIDDEN).await;
    assert_eq!(
        get(agents, &reader_token, StatusCode::OK).await,
        json!([{"id":agent,"label":"Lab Source","message_count":2}])
    );
    assert_eq!(
        get(&people, &reader_token, StatusCode::OK).await,
        json!([{"connection_id":connection,"label":"guest","user_id":"guest",
                "platform":"internal","message_count":1}])
    );
    let rows = get(candidates, &reader_token, StatusCode::OK).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["source_id"], json!(message));
    assert_eq!(rows[0]["input_preview"], "First prompt");
    assert_eq!(rows[0]["label"], "internal · garden · guest");

    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
         WHERE a.id=$1 AND p.code IN ('MEMORY_EXTRACTION_EVALUATION_ACCESS','EVALUATION_ACCESS')",
    )
    .bind(assignment)
    .execute(&pool)
    .await
    .unwrap();
    let work = Uuid::new_v4();
    let round = Uuid::new_v4();
    sqlx::query(
        "WITH topic AS (INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Sources') RETURNING id),
         item AS (INSERT INTO memory_items(id,owner_agent_id,resource_id,content_hash)
             VALUES(gen_random_uuid(),$1,'lab-source',repeat('0',64)) RETURNING id),
         room AS (INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
             VALUES(gen_random_uuid(),$2,'garden','Garden','direct','text') RETURNING id),
         turn AS (INSERT INTO conversation_rounds(id,room_id,status,topic_id,contact_memory_item_id)
             SELECT $3,room.id,'SUCCEEDED',topic.id,item.id FROM room,topic,item RETURNING id),
         membership AS (INSERT INTO conversation_round_messages(round_id,message_id,role,sequence)
             SELECT id,$4,'input',1 FROM turn)
         INSERT INTO work(id,label,agent_id,status,ai,cost,topic_id,created_at)
         SELECT $5,'Work candidate',$1,'SUCCESS',true,0,id,now()-interval '1 minute' FROM topic",
    )
    .bind(agent)
    .bind(connection)
    .bind(round)
    .bind(message)
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    let rows = get(memory, &reader_token, StatusCode::OK).await;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["source_id"], json!(round));
    assert_eq!(rows[0]["input_preview"], "First prompt");
    assert_eq!(rows[1]["work_id"], json!(work));
    let rows = get("memory_extraction/candidates?search=prompt", &reader_token, StatusCode::OK).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["source_id"], json!(round));
    assert_eq!(get("work_analysis/candidates", &reader_token, StatusCode::OK).await, json!([]));
    sqlx::query(
        "UPDATE work SET messenger_connection_id=$1,
         messages='[{\"external_message_id\":\"origin\"}]'::jsonb WHERE id=$2",
    )
    .bind(connection)
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    let preview = format!(
        "topic-classification/message-preview?agent_id={agent}&user_id=guest\
         &date_from=2020-01-01T00:00:00Z&date_to=2099-12-31T23:59:59Z&connection_id="
    );
    let path = format!("{preview}{connection}");
    get(&path, &other, StatusCode::NOT_FOUND).await;
    get(&format!("{preview}2147483647"), &reader_token, StatusCode::NOT_FOUND).await;
    let result = get(&path, &reader_token, StatusCode::OK).await;
    assert_eq!(result["total_count"], 2);
    assert_eq!(result["truncated"], false);
    let entries = result["messages"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for (index, entry) in entries.iter().enumerate() {
        let payload = &entry["message"];
        assert_eq!(payload["external_message_id"], json!(format!("message-{}", index + 1)));
        assert_eq!(payload["room_external_id"], "exchange");
        assert_eq!(payload["platform"], "lab");
        if entry["journal_message_id"] == json!(message) {
            assert_eq!(entry["detected_topic"], "Sources");
            assert_eq!(payload["sender_external_id"], "human");
        } else {
            assert_eq!(payload["sender_agent_id"], json!(agent));
        }
    }
    shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_comparison_pages_pair_frozen_outputs_only_with_mechanism_access() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (viewer, _) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
    let (other, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let left = Uuid::new_v4();
    let right = Uuid::new_v4();
    sqlx::query(
        "WITH dataset AS (
            INSERT INTO lab_evaluation_datasets(id,mechanism,name)
            VALUES(gen_random_uuid(),'planner','Synthetic comparison') RETURNING id
         ), runs AS (
            INSERT INTO lab_evaluation_runs(id,dataset_id,status,configuration_snapshot)
            SELECT run_id,d.id,'completed',$3 FROM dataset d, unnest(ARRAY[$1::uuid,$2::uuid]) run_id
            RETURNING id
         )
         INSERT INTO lab_judgment_campaigns(id,run_id,sequence,configuration)
         SELECT gen_random_uuid(),id,1,'{}' FROM runs",
    )
    .bind(left)
    .bind(right)
    .bind(json!({"fingerprints":{"corpus":"a","candidate":"b"}}))
    .execute(&pool)
    .await
    .unwrap();
    let snapshot = json!({"input_data":{"prompt":"Frozen"},"expected_output":"Reference"});
    sqlx::query(
        "INSERT INTO lab_evaluation_run_cases
         (id,run_id,case_snapshot,actual_output,score_details,score_percent,created_at)
         VALUES (gen_random_uuid(),$1,$3,$4,'{}',0,now()-interval '1 minute'),
                (gen_random_uuid(),$2,$3,$5,'{}',20,now()),
                (gen_random_uuid(),$1,$6,NULL,'{}',NULL,now())",
    )
    .bind(left)
    .bind(right)
    .bind(&snapshot)
    .bind(json!({"text":"Before"}))
    .bind(json!({"text":"After"}))
    .bind(json!({"input_data":{"prompt":"Unmatched"},"expected_output":false}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE lab_evaluation_run_cases
         SET cost=CASE WHEN run_id=$1 THEN 0.125 ELSE 0.5 END WHERE run_id IN ($1,$2)",
    )
    .bind(left)
    .bind(right)
    .execute(&pool)
    .await
    .unwrap();
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let path = format!("{endpoint}/planner/runs/compare?left_run_id={left}&right_run_id={right}");
    let get = async |url: &str, token: &str, status: StatusCode| {
        let response = client.get(url).bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(), status, "{url}");
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    get(&path, &other, StatusCode::FORBIDDEN).await;
    get(&path.replace("planner", "dispatcher"), &other, StatusCode::NOT_FOUND).await;
    for invalid in ["limit=501", "offset=-1", "focus=dimension", "axis=other", "dimension=A"] {
        get(&format!("{path}&{invalid}"), &viewer, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let report = get(&format!("{path}&limit=1"), &viewer, StatusCode::OK).await;
    assert_eq!(report["comparable"], true);
    assert_eq!(report["next_offset"], 1);
    assert_eq!(report["summary"]["matched"], 1);
    assert_eq!(report["summary"]["missing_right"], 1);
    assert_eq!(report["summary"]["unjudged"], 1);
    assert_eq!(report["left"]["id"], json!(left));
    assert_eq!(report["right"]["id"], json!(right));
    assert_eq!(report["economics"]["left"]["observations"], 2);
    assert_eq!(report["economics"]["right"]["observations"], 1);
    assert_eq!(report["economics"]["left"]["candidate"]["recorded_cost"], 0.25);
    assert_eq!(report["economics"]["right"]["candidate"]["recorded_cost"], 0.5);
    let swapped = format!("{endpoint}/planner/runs/compare?left_run_id={right}&right_run_id={left}");
    let reversed = get(&swapped, &viewer, StatusCode::OK).await;
    assert_eq!(reversed["economics"]["right"], report["economics"]["left"]);
    assert_eq!(reversed["economics"]["left"], report["economics"]["right"]);
    let identical = get(&path.replace(&right.to_string(), &left.to_string()), &viewer, StatusCode::OK).await;
    assert_eq!(identical["economics"]["right"], report["economics"]["left"]);
    assert_eq!(identical["left"], identical["right"]);
    let item = &report["items"][0];
    assert_eq!(item["input"], snapshot["input_data"]);
    assert_eq!(item["reference"], snapshot["expected_output"]);
    assert_eq!(item["left_output"]["text"], "Before");
    assert_eq!(item["right_output"]["text"], "After");
    assert!(item["introduced_critical"].is_null());
    let last = get(&format!("{path}&offset=1"), &viewer, StatusCode::OK).await;
    assert_eq!(last["summary"], report["summary"]);
    assert_eq!(last["items"][0]["pairing"], "missing");
    assert!(last["items"][0]["right_output"].is_null());
    let filtered = get(&format!("{path}&focus=critical"), &viewer, StatusCode::OK).await;
    assert_eq!(filtered["items"], json!([]));
    assert_eq!(filtered["summary"], report["summary"]);
    shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_process_campaign_checks_both_grants_and_current_owner() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new().connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (manager, assignment) = reader(&pool, "PROCESS_EVALUATION_ACCESS").await;
    let (other, second) = reader(&pool, "PROCESS_EVALUATION_EDIT").await;
    let id = Uuid::new_v4();
    let dataset = Uuid::new_v4();
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Lab campaign','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT a.user_id,t.id,$2,'Campaign','Owner'
         FROM assignments a CROSS JOIN title t WHERE a.id=$1 RETURNING id",
    )
    .bind(assignment)
    .bind(format!("lab-{}", id.simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH sharing AS (
            INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'document') RETURNING id
         ), doc AS (
            INSERT INTO documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
                                  resource_id,content_hash,document_format,media_type,content)
            SELECT $1,id,'document','Synthetic Data',$2,'native',$1::uuid::text,repeat('0',64),
                   'data','application/json','{}' FROM sharing RETURNING id
         ), campaign AS (
            INSERT INTO lab_process_campaigns(id,owner_agent_id,dataset_document_id,
                     process_code,title,invocation_key,fingerprint,status)
            SELECT $3,$2,id,'example','Synthetic','test','hash','completed' FROM doc RETURNING id
         )
         INSERT INTO lab_process_cases(id,campaign_id,position,input,evidence)
         SELECT gen_random_uuid(),id,n,'{}',jsonb_build_object('definition_revision',2)
         FROM campaign, generate_series(1,2) n",
    )
    .bind(dataset)
    .bind(agent)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let path = format!("{endpoint}/process-campaigns/{id}?page=2&page_size=1");
    let dataset_path = format!("{endpoint}/process-campaigns/datasets/{dataset}");
    let code = format!("lab_{}", id.simple());
    let create = async |token: &str, body: &Value, status: StatusCode| {
        let response = client
            .post(format!("{endpoint}/process-campaigns/datasets"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    let request = json!({
        "agent_id":agent,"title":"Saved editor simulation","invocation_key":"save-human",
        "process_code":code,"cases":[{"input":{"n":3},"simulation_context":{}}]
    });
    let link = async |token: &str, status: StatusCode| {
        let response = client
            .post(format!("{endpoint}/process-campaigns/tests"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(json!({"code":code,"dataset_id":dataset}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        if status == StatusCode::NO_CONTENT {
            assert!(response.text().await.unwrap().is_empty());
        }
    };
    let tests = async |token: &str, suffix: &str, status: StatusCode| {
        let response = client
            .get(format!("{endpoint}/process-campaigns/tests?code={code}{suffix}"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    let cases = async |token: &str, status: StatusCode| {
        let response = client.get(&dataset_path).bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(), status);
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    let get = async |token: &str, status: StatusCode| {
        let response = client.get(&path).bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(), status);
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    get(&manager, StatusCode::FORBIDDEN).await;
    cases(&manager, StatusCode::FORBIDDEN).await;
    tests(&manager, "", StatusCode::FORBIDDEN).await;
    link(&other, StatusCode::FORBIDDEN).await;
    create(&other, &request, StatusCode::FORBIDDEN).await;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
         WHERE a.id IN ($1,$2) AND p.code='PROCESS_READ'",
    )
    .bind(assignment)
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    get(&other, StatusCode::FORBIDDEN).await;
    cases(&other, StatusCode::NOT_FOUND).await;
    cases(&manager, StatusCode::UNPROCESSABLE_ENTITY).await;
    let source = json!({"synthetic":true,"cases":[
        {"input":{"hidden":"live only"}},
        {"input":{"n":3},"simulation_context":{"events":{},"expected_error":null}}
    ]}).to_string();
    sqlx::query("UPDATE documents SET content=$1,content_hash=encode(sha256(convert_to($1,'UTF8')),'hex') WHERE id=$2")
        .bind(source)
        .bind(dataset)
        .execute(&pool)
        .await
        .unwrap();
    let saved = cases(&manager, StatusCode::OK).await;
    tests(&manager, "", StatusCode::NOT_FOUND).await;
    sqlx::query(
        "WITH cfg AS (
             INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
         ), service AS (
             INSERT INTO services(code,label,description,connection_schema)
             VALUES($1,'Synthetic Lab','','{}') RETURNING id
         ), def AS (
             INSERT INTO process_definitions(owner_user_id,service_id,engine_process_id,label,
                                             code,bpmn_xml,share_id,share_kind)
             SELECT a.user_id,s.id,$1,'Linked test',$1,$2,cfg.id,'process'
             FROM cfg CROSS JOIN service s CROSS JOIN assignments a WHERE a.id=$3 RETURNING id
         )
         INSERT INTO lab_process_tests(process_id,dataset_document_id) SELECT id,$4 FROM def",
    )
    .bind(&code)
    .bind(r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:lab">
        <process id="linked" isExecutable="true">
            <startEvent id="start"/><endEvent id="end"/>
            <sequenceFlow id="flow" sourceRef="start" targetRef="end"/>
        </process>
    </definitions>"#)
    .bind(assignment)
    .bind(dataset)
    .execute(&pool)
    .await
    .unwrap();
    tests(&other, "", StatusCode::FORBIDDEN).await;
    link(&manager, StatusCode::FORBIDDEN).await;
    create(&manager, &request, StatusCode::FORBIDDEN).await;
    let linked = json!({"total":1,"items":[{"id":dataset,"title":"Synthetic Data"}]});
    assert_eq!(tests(&manager, "", StatusCode::OK).await, linked);
    assert_eq!(
        tests(&manager, "&page=2&page_size=1", StatusCode::OK).await,
        json!({"total":1,"items":[]})
    );
    tests(&manager, "&page_size=501", StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(saved, json!([{"input":{"n":3},"expected":null,"files":[],"responses":{},
                              "simulation_context":{"start_event_id":null}}]));
    let report = get(&manager, StatusCode::OK).await;
    assert_eq!(report["total"], 2);
    assert_eq!(report["items"][0]["position"], 2);
    assert_eq!(report["definition_revision"], 2);
    assert_eq!(report["dataset_uri"], format!("data://{dataset}"));
    assert!(report["items"][0].get("input").is_none());
    sqlx::query(
        "UPDATE agents SET user_id=(SELECT user_id FROM assignments WHERE id=$1) WHERE id=$2",
    )
    .bind(second)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    get(&manager, StatusCode::FORBIDDEN).await;
    get(&other, StatusCode::OK).await;
    cases(&manager, StatusCode::NOT_FOUND).await;
    assert_eq!(cases(&other, StatusCode::OK).await, saved);
    // Definition ownership and Data visibility change independently.
    assert_eq!(tests(&manager, "", StatusCode::OK).await, json!({"total":0,"items":[]}));
    tests(&other, "", StatusCode::FORBIDDEN).await;
    sqlx::query(
        "UPDATE share_configs SET global_access=1
         WHERE id=(SELECT share_id FROM process_definitions WHERE code=$1)",
    )
    .bind(&code)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(tests(&other, "", StatusCode::OK).await, linked);
    // Read access alone is insufficient even when the editor owns the Data.
    link(&other, StatusCode::FORBIDDEN).await;
    create(&other, &request, StatusCode::FORBIDDEN).await;
    sqlx::query("DELETE FROM lab_process_tests WHERE dataset_document_id=$1")
        .bind(dataset)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE share_configs SET global_access=2
         WHERE id=(SELECT share_id FROM process_definitions WHERE code=$1)",
    )
    .bind(&code)
    .execute(&pool)
    .await
    .unwrap();
    let replace_cases = async |content: String| {
        sqlx::query("UPDATE documents SET content=$1,content_hash=encode(sha256(convert_to($1,'UTF8')),'hex') WHERE id=$2")
            .bind(content)
            .bind(dataset)
            .execute(&pool)
            .await
            .unwrap();
    };
    replace_cases(json!({"synthetic":true,"cases":[{"input":{}}]}).to_string()).await;
    link(&other, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(tests(&other, "", StatusCode::OK).await, json!({"total":0,"items":[]}));
    replace_cases(json!({"synthetic":true,"cases":saved}).to_string()).await;
    tokio::join!(
        link(&other, StatusCode::NO_CONTENT),
        link(&other, StatusCode::NO_CONTENT)
    );
    assert_eq!(tests(&other, "", StatusCode::OK).await, linked);

    let mut ordinary = request.clone();
    ordinary["cases"] = json!([{"input":{"n":0}}]);
    create(&other, &ordinary, StatusCode::UNPROCESSABLE_ENTITY).await;
    let key = format!("lab-process-dataset:{agent}:save-human");
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM documents WHERE creation_key=$1)"
    ).bind(&key).fetch_one(&pool).await.unwrap());
    let (a,b) = tokio::join!(
        create(&other, &request, StatusCode::CREATED),
        create(&other, &request, StatusCode::CREATED)
    );
    assert_eq!(a,b);
    let created = a["dataset_id"].as_str().unwrap().parse::<Uuid>().unwrap();
    assert_eq!(a,json!({"dataset_id":created,"dataset_uri":format!("data://{created}"),"revision":1}));
    assert_eq!(tests(&other, "", StatusCode::OK).await["total"], 2);
    assert_eq!(
        sqlx::query_scalar::<_,i64>(
            "SELECT count(*) FROM documents d JOIN document_revisions r ON r.document_id=d.id
             JOIN assignments a ON a.user_id=d.owner_user_id AND r.author_user_id=a.user_id
             JOIN lab_process_tests t ON t.dataset_document_id=d.id
             JOIN process_definitions p ON p.id=t.process_id
             WHERE d.id=$1 AND a.id=$2 AND p.code=$3 AND d.creation_key=$4
               AND d.owner_agent_id IS NULL AND r.author_agent_id IS NULL AND r.revision=1
               AND d.document_format='data' AND d.content=r.content"
        ).bind(created).bind(second).bind(&code).bind(&key).fetch_one(&pool).await.unwrap(),
        1
    );
    let read_saved = async |token:&str, status:StatusCode| {
        let response=client.get(format!("{endpoint}/process-campaigns/datasets/{created}"))
            .bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(),status);
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    assert_eq!(read_saved(&other,StatusCode::OK).await,saved);
    read_saved(&manager,StatusCode::NOT_FOUND).await;
    let mut changed = request.clone();
    changed["cases"][0]["input"]["n"] = json!(77);
    create(&other, &changed, StatusCode::CONFLICT).await;
    // Regular synthetic inputs need no Process link or simulation context.
    ordinary["process_code"] = Value::Null;
    ordinary["invocation_key"] = json!("standalone");
    create(&other, &ordinary, StatusCode::CREATED).await;
    assert_eq!(tests(&other, "", StatusCode::OK).await["total"], 2);

    let (coexist, stop_coexist, coexist_server) = serve_app(&pool, coexist_routes()).await;
    let cancel_at = async |endpoint: &str, token: &str, expected: StatusCode| {
        let response = client
            .post(format!("{endpoint}/process-campaigns/{id}/cancel"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    let cancel = async |token: &str, expected: StatusCode| {
        cancel_at(&coexist, token, expected).await
    };
    // The editor manages the agent but still needs a Process launch grant.
    let launch = json!({"agent_id":agent,"code":code,"title":"Campaign",
        "invocation_key":"denied","dataset_id":created,"mode":"simulation"});
    assert_eq!(client.post(format!("{endpoint}/process-campaigns"))
        .bearer_auth(&other).header("Content-Type","application/json")
        .body(launch.to_string()).send().await.unwrap().status(),StatusCode::FORBIDDEN);
    cancel(&other, StatusCode::FORBIDDEN).await;
    cancel_at(&endpoint, &other, StatusCode::FORBIDDEN).await;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
         WHERE a.id IN ($1,$2) AND p.code='PROCESS_LAUNCH'",
    )
    .bind(assignment)
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(cancel(&other, StatusCode::ACCEPTED).await["status"], "completed");
    assert_eq!(cancel_at(&endpoint, &other, StatusCode::ACCEPTED).await["status"], "completed");
    let lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE lab_process_campaigns SET status='running',lease_token=$2,
         lease_until=now()+interval '1 minute' WHERE id=$1",
    )
    .bind(id)
    .bind(lease)
    .execute(&pool)
    .await
    .unwrap();
    cancel(&manager, StatusCode::FORBIDDEN).await;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
         WHERE a.id=$1 AND p.code='PROCESS_EVALUATION_EDIT'",
    )
    .bind(assignment)
    .execute(&pool)
    .await
    .unwrap();
    // Both privileges on the previous manager cannot replace current ownership.
    cancel(&manager, StatusCode::FORBIDDEN).await;
    cancel_at(&endpoint, &manager, StatusCode::FORBIDDEN).await;
    cancel_at(&endpoint, &other, StatusCode::CONFLICT).await;
    link(&manager, StatusCode::NOT_FOUND).await;
    create(&manager, &request, StatusCode::FORBIDDEN).await;
    assert_eq!(get(&other, StatusCode::OK).await["status"], "running");
    let (a, b) = tokio::join!(
        cancel(&other, StatusCode::ACCEPTED),
        cancel(&other, StatusCode::ACCEPTED)
    );
    assert_eq!(a, b);
    assert_eq!(a["status"], "cancelling");
    assert_eq!(a["items"][0]["status"], "queued");
    assert_eq!(a["page_size"], 50);
    let stamp = async || {
        sqlx::query_scalar::<_, String>(
            "SELECT updated_at::text FROM lab_process_campaigns
             WHERE id=$1 AND lease_token=$2 AND status='cancelling'",
        )
        .bind(id)
        .bind(lease)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let first = stamp().await;
    assert_eq!(cancel(&other, StatusCode::ACCEPTED).await, a);
    assert_eq!(stamp().await, first);
    for terminal in ["cancelled", "failed"] {
        sqlx::query("UPDATE lab_process_campaigns SET status=$2 WHERE id=$1")
            .bind(id)
            .bind(terminal)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(cancel(&other, StatusCode::ACCEPTED).await["status"], terminal);
    }

    // A failed observation can leave an admitted process alive.
    let run = Uuid::new_v4();
    sqlx::query(
        "WITH config AS (
            INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
         ), definition AS (
            INSERT INTO process_definitions(service_id,engine_process_id,label,share_id,share_kind)
            SELECT s.id,$1::uuid::text,'Synthetic campaign',c.id,'process'
            FROM config c CROSS JOIN services s WHERE s.code='process' RETURNING id
         ), active AS (
            INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status)
            SELECT $1,id,$2,'galaris',$1::uuid::text,'synthetic','waiting' FROM definition RETURNING id
         )
         UPDATE lab_process_cases SET run_id=active.id,status='running' FROM active
         WHERE campaign_id=$3 AND position=1",
    )
    .bind(run)
    .bind(agent)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let pending = cancel(&other, StatusCode::ACCEPTED).await;
    assert_eq!(pending["status"], "cancelling");
    assert_eq!(pending["items"][0]["run_id"], json!(run));
    assert_eq!(pending["items"][0]["status"], "running");
    stop_coexist.cancel();
    coexist_server.await.unwrap();
    Box::pin(standalone_cancel::exercise(&pool, id, agent, async |status| {
        cancel_at(&endpoint, &other, status).await
    }))
    .await;
    Box::pin(standalone_start::exercise(&pool, &endpoint, agent, id, &other, &manager)).await;
    // Transferring the agent does not transfer a person's Data or make its
    // idempotency key reusable by the new manager.
    sqlx::query(
        "UPDATE agents SET user_id=(SELECT user_id FROM assignments WHERE id=$1) WHERE id=$2",
    )
    .bind(assignment)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    read_saved(&manager, StatusCode::NOT_FOUND).await;
    assert_eq!(read_saved(&other, StatusCode::OK).await, saved);
    create(&manager, &request, StatusCode::CONFLICT).await;
    create(&other, &request, StatusCode::FORBIDDEN).await;
    shutdown.cancel();
    task.await.unwrap();
}
