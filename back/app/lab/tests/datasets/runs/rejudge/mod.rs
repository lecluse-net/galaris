use super::*;
use crate::app::{
    lab::routes::tests::{reader, serve},
    inference::transport::provider_transport,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_datasets_rejudge_once_with_frozen_outputs_and_current_rights() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
    let (other, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let run = Uuid::new_v4();
    let (provider, judge_id): (i32, i32) = sqlx::query_as(
        r#"WITH p AS (
             INSERT INTO llm_providers(name,base_url,configuration)
             VALUES($1,'https://judge.invalid','{"private":"é"}') RETURNING id
           ) INSERT INTO llms(llm_provider_id,code,llm_name,label,service_capabilities)
             SELECT id,$2,'test-model','Synthetic judge','["decision"]' FROM p
             RETURNING llm_provider_id,id"#,
    )
    .bind(format!("Synthetic judge {run}"))
    .bind(format!("judge-{}", run.simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH d AS (INSERT INTO lab_evaluation_datasets(id,mechanism,name)
                    VALUES(gen_random_uuid(),'planner',$2) RETURNING id)
         INSERT INTO lab_evaluation_runs(id,dataset_id,status,phase,total_cases,completed_cases,
            judged_cases,candidate_cost,judge_cost,max_cost,analysis_markdown,finished_at,
            cancel_requested,lease_token,lease_expires_at,score_percent)
         SELECT $1,id,'completed','judgment',1,1,1,2,1,3,'old',now(),true,gen_random_uuid(),now(),90 FROM d"
    ).bind(run).bind(format!("Synthetic judgment {run}")).execute(&pool).await.unwrap();
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let post = |mechanism: &str, token: &str| {
        client
            .post(format!("{endpoint}/{mechanism}/runs/{run}/rejudge"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(json!({"judge_llm_id":judge_id}).to_string())
            .send()
    };
    for token in [&viewer, &other] {
        assert_eq!(
            post("planner", token).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        post("dispatcher", &other).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let rejected = async |expected: &str| {
        let response = post("planner", &editor).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(response.text().await.unwrap().contains(expected));
    };
    rejected("Benchmark budget exhausted").await;
    sqlx::query("UPDATE lab_evaluation_runs SET max_cost=5 WHERE id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    rejected("No saved candidate output").await;
    sqlx::query(
        r#"WITH result AS (
            INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,actual_output,score_details,
                judge_output,structured_score_percent,score_percent,verdict)
            VALUES(gen_random_uuid(),$1,'{"id":"fixture","input_data":{"variable_value":"x"}}',
                '{"answer":3}','{"judge_status":"completed","checks":[1]}','{"previous":true}',80,90,'pass')
            RETURNING id
          ), campaign AS (
            INSERT INTO lab_judgment_campaigns(id,run_id,sequence,status,configuration)
            VALUES(gen_random_uuid(),$1,1,'completed','{"old":true}') RETURNING id
          ) INSERT INTO lab_judgment_results(id,campaign_id,result_id,status,verdict,score_percent,output)
            SELECT gen_random_uuid(),campaign.id,result.id,'completed','pass',90,'{"previous":true}'
            FROM campaign,result"#
    ).bind(run).execute(&pool).await.unwrap();
    rejected("Select an available chat model").await;
    sqlx::query(r#"UPDATE llms SET service_capabilities='["chat"]' WHERE id=$1"#)
        .bind(judge_id)
        .execute(&pool)
        .await
        .unwrap();
    let (one, two) = tokio::join!(post("planner", &editor), post("planner", &editor));
    let mut responses = [one.unwrap(), two.unwrap()];
    responses.sort_by_key(|r| r.status());
    let [accepted, duplicate] = responses;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(duplicate.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = serde_json::from_str(&accepted.text().await.unwrap()).unwrap();
    assert_eq!(body["status"], "queued");
    assert_eq!(body["phase"], "judgment");
    assert_eq!(body["judged_cases"], 0);
    assert_eq!(body["completed_cases"], 1);
    assert_eq!(body["cancel_requested"], false);
    assert!(body["analysis_markdown"].is_null() && body["finished_at"].is_null());
    assert!(body.get("lease_token").is_none());
    let canonical = format!(
        r#"{{"capabilities": ["chat"], "configuration": {{"private": "\u00e9"}}, "endpoint": "https://judge.invalid", "model": "test-model", "provider": {provider}}}"#
    );
    assert_eq!(
        body["judge_llm_snapshot"],
        json!({
            "id":judge_id,"code":format!("judge-{}",run.simple()),"model":"test-model",
            "provider":format!("Synthetic judge {run}"),"label":"Synthetic judge",
            "binding":hex::encode(Sha256::digest(canonical.as_bytes()))
        })
    );
    let config: Value = sqlx::query_scalar(
        r#"SELECT c.configuration FROM lab_judgment_campaigns c
           JOIN lab_evaluation_runs r ON r.id=c.run_id
           JOIN lab_evaluation_run_cases a ON a.run_id=r.id
           JOIN lab_judgment_results j ON j.result_id=a.id
           JOIN lab_judgment_campaigns old ON old.id=j.campaign_id
           JOIN assignments editor ON editor.id=$3 AND editor.user_id=c.created_by
           WHERE r.id=$1 AND c.sequence=2 AND c.status='queued' AND c.judge_llm_id=$2
             AND c.updated_by=editor.user_id AND r.updated_by=editor.user_id AND a.updated_by=editor.user_id
             AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
             AND r.candidate_cost=2 AND r.judge_cost=1 AND r.score_percent IS NULL
             AND a.score_details='{"judge_status":"pending","checks":[1]}'
             AND a.actual_output='{"answer":3}' AND a.structured_score_percent=80
             AND a.judge_output IS NULL AND a.score_percent IS NULL AND a.verdict IS NULL
             AND j.output='{"previous":true}' AND old.configuration='{"old":true}'"#,
    )
    .bind(run)
    .bind(judge_id)
    .bind(assignment)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(config["model"], body["judge_llm_snapshot"]);
    assert_eq!(config["pass_threshold"], 75);
    assert!(config.get("reasoning_effort").is_some());
    assert!(
        config["rubric"]["dimensions"]
            .as_array()
            .is_some_and(|d| !d.is_empty())
    );
    assert!(
        config["rubric"]["version"]
            .as_str()
            .unwrap()
            .starts_with("planner-")
    );
    sqlx::query("UPDATE assignments SET deleted_at=now() WHERE id=$1")
        .bind(assignment)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        post("planner", &editor).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    shutdown.cancel();
    task.await.unwrap();
}
