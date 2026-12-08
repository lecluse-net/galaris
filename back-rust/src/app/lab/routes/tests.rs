use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::llm::rig::provider_transport;

async fn reader(pool: &PgPool, privilege: &str) -> (String, i32) {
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
    sqlx::query("INSERT INTO lab_evaluation_runs (id, dataset_id, status) VALUES ($1, $2, 'completed')")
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
        "rubric": {"version": "synthetic/v1", "dimensions": [{"code": "grounding", "weight": 1}]},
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/api/evaluation", listener.local_addr().unwrap());
    let planner_url = format!("{endpoint}/planner/runs/{run}/judge-repeatability");
    let shutdown = CancellationToken::new();
    let task = tokio::spawn({
        let state = AppState { pool: pool.clone(), secure_cookies: false, encryption: None, shutdown: shutdown.clone() };
        let stop = shutdown.clone();
        async move {
            axum::serve(listener, routes().with_state(state))
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        }
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    assert_eq!(client.get(&planner_url).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        client.get(&planner_url).bearer_auth(&dispatcher).send().await.unwrap().status(),
        StatusCode::FORBIDDEN,
    );
    assert_eq!(
        client.get(format!("{endpoint}/dispatcher/runs/{run}/judge-repeatability"))
            .bearer_auth(&dispatcher).send().await.unwrap().status(),
        StatusCode::NOT_FOUND,
    );
    for token in [&reader, &editor] {
        let response = client.get(&planner_url).bearer_auth(token).send().await.unwrap();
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
        assert_eq!(group["outputs"], 2);
        assert_eq!(group["expected_judgments"], 4);
        assert_eq!(group["recorded_judgments"], 2);
        assert_eq!(group["missing_judgments"], 2);
        assert_eq!(group["repeated_outputs"], 1);
        assert_eq!(group["absolute_score_difference"]["mean"], 100.0);
        assert_eq!(group["verdict_disagreement_percent"]["mean"], 100.0);
        assert!(group["absolute_score_difference"]["upper"].is_null());
    }
    sqlx::query("UPDATE assignments SET deleted_at = now() WHERE id = $1")
        .bind(reader_assignment)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(client.get(&planner_url).bearer_auth(&reader).send().await.unwrap().status(), StatusCode::FORBIDDEN);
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
            client.get(&url).bearer_auth(&editor).send().await.unwrap().status(),
            StatusCode::FORBIDDEN,
        );
        assert_eq!(
            client.get(url).bearer_auth(&work_reader).send().await.unwrap().status(),
            StatusCode::OK,
        );
    }

    shutdown.cancel();
    task.await.unwrap();
}
