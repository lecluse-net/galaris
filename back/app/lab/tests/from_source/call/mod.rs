use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::app::lab::routes::tests::{reader, serve};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_from_source_scopes_calls_and_invalidates_changed_prompt_confirmation()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let (other, _) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
    let dataset = Uuid::new_v4();
    let work = Uuid::new_v4();
    let source = Uuid::new_v4();
    let system = "You are the Planner. You receive an objective";
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name,configuration)
        VALUES($1,'planner','Synthetic planning',$2)",
    )
    .bind(dataset)
    .bind(json!({"system_prompt":system}))
    .execute(&pool)
    .await?;
    let agent:i32=sqlx::query_scalar("WITH title AS (
        INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,a.user_id,title.id,'Synthetic','Planner' FROM title, assignments a WHERE a.id=$2 RETURNING id")
        .bind(format!("planner-{source}")).bind(assignment).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO work(id,agent_id,label,objective,revision,ai,cost,status)
        VALUES($1,$2,'Synthetic Work','Verify the report',7,true,0,'SUCCESS')",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO llm_calls(id,work_id,started_at,created_at,updated_at,status,provider_name,
            effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
            reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
            cache_write_tokens,reasoning_tokens,duration)
        VALUES($1,$2,now(),now(),now(),'completed','Synthetic','effective','requested',false,
            '[]','Plan the report',$3,'','synthetic-private',$4,'{}',0,0,0,0,0,0,0)")
        .bind(source).bind(work).bind(system)
        .bind(json!([{"arguments":{"clarification_questions":["Which report?"]}},{"arguments":"not JSON"}]))
        .execute(&pool).await?;
    let (endpoint, shutdown, task) = serve(&pool).await;
    let url = format!("{endpoint}/planner/datasets/{dataset}/cases/from-source");
    let client = reqwest::Client::builder().no_proxy().build()?;
    let create = |token: &str, data: &Value| client.post(&url).bearer_auth(token).json(data).send();
    let mut body = json!({"source_id":source});
    assert_eq!(
        create(&viewer, &body).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(create(&other, &body).await?.status(), StatusCode::NOT_FOUND);
    let response = create(&editor, &body).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let case: Value = response.json().await?;
    assert_eq!(case["source_work_id"], json!(work));
    assert_eq!(case["source_work_revision"], 7);
    assert_eq!(case["name"], "Synthetic Work");
    assert_eq!(case["readiness"], "draft");
    assert_eq!(case["input_data"]["variable_value"], "Verify the report");
    assert_eq!(
        case["expected_output"]["clarification_questions"][0],
        "Which report?"
    );
    assert_eq!(case["reference"]["llm_call_id"], json!(source));
    assert_eq!(case["source_capture"]["output"], case["expected_output"]);
    assert_eq!(case["source_capture"]["prompts"]["system_prompt"], system);
    assert!(!case.to_string().contains("synthetic-private"));

    // The same scope must hold when only the frozen request and result
    // references remain in SQL. Roll back this variant before legacy replay.
    {
        use crate::app::inference::store::files;
        let mut tx = pool.begin().await?;
        let owner: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_one(&mut *tx)
            .await?;
        let run = crate::app::lab::routes::tests::compact_planner_call(
            &mut tx, source, system, "Current report",
        )
        .await?;
        let markers = super::markers("planner");
        let selected = super::trace::work_call(&mut tx, work, "planner", markers).await?;
        assert_eq!(selected, Some(source));
        let headers = axum::http::HeaderMap::new();
        assert!(
            super::load(&mut tx, "planner", &headers, source, Some(-1))
                .await
                .is_err()
        );
        let capture = super::load_for_work(&mut tx, "planner", &headers, source, Some(owner), work)
            .await
            .unwrap();
        assert_eq!(
            capture.capture["output"]["clarification_questions"][0],
            "Which month?"
        );
        sqlx::query("UPDATE llm_calls SET usage=$2 WHERE id=$1")
            .bind(source)
            .bind(json!({"trace_retention":"expired"}))
            .execute(&mut *tx)
            .await?;
        assert!(
            super::load(&mut tx, "planner", &headers, source, Some(owner))
                .await
                .is_err()
        );
        tx.rollback().await?;
        files::cleanup_test_run(run);
    }

    sqlx::query(
        "UPDATE lab_evaluation_datasets SET configuration=$2,revision=revision+1 WHERE id=$1",
    )
    .bind(dataset)
    .bind(json!({"system_prompt":"Different prompt"}))
    .execute(&pool)
    .await?;
    for attempt in 0..2 {
        let response = create(&editor, &body).await?;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let conflict: Value = response.json().await?;
        assert_eq!(conflict["detail"]["code"], "dataset_parameters_mismatch");
        body["confirmation_token"] = conflict["detail"]["confirmation_token"].clone();
        assert!(body["confirmation_token"].is_string());
        if attempt == 0 {
            sqlx::query("UPDATE lab_evaluation_datasets SET revision=revision+1 WHERE id=$1")
                .bind(dataset)
                .execute(&pool)
                .await?;
        }
    }
    let confirmed = create(&editor, &body).await?;
    assert_eq!(confirmed.status(), StatusCode::CREATED);
    let case: Value = confirmed.json().await?;
    assert_eq!(
        case["source_capture"]["parameter_confirmation"]["dataset_revision"],
        3
    );
    sqlx::query("INSERT INTO llm_calls(id,work_id,started_at,created_at,updated_at,status,provider_name,
            effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
            reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
            cache_write_tokens,reasoning_tokens,duration)
        SELECT gen_random_uuid(),work_id,started_at,created_at-interval '1 hour',updated_at,status,provider_name,
            effective_model,requested_model,stream,request_messages,'Earlier question',system_prompt,response_text,
            reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
            cache_write_tokens,reasoning_tokens,duration FROM llm_calls WHERE id=$1")
        .bind(source).execute(&pool).await?;
    sqlx::query("UPDATE llm_calls SET tool_calls='[]' WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE work SET plan=$2 WHERE id=$1")
        .bind(work)
        .bind(json!({"clarification_questions":["Which period?"]}))
        .execute(&pool)
        .await?;
    assert_eq!(
        create(&editor, &body).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let from_work = client
        .post(format!(
            "{endpoint}/planner/datasets/{dataset}/cases/from-work"
        ))
        .bearer_auth(&editor)
        .json(&json!({"work_id":work}))
        .send()
        .await?;
    assert_eq!(from_work.status(), StatusCode::CREATED);
    let case: Value = from_work.json().await?;
    assert_eq!(case["reference"]["llm_call_id"], json!(source));
    assert_eq!(
        case["expected_output"]["clarification_questions"][0],
        "Which period?"
    );
    assert_eq!(case["source_capture"]["input_data"], "Plan the report");
    assert!(case["source_capture"].get("prompts").is_none());
    sqlx::query("UPDATE llm_calls SET status='failed' WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await?;
    assert_eq!(
        create(&editor, &body).await?.status(),
        StatusCode::NOT_FOUND
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1")
            .bind(dataset)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 3);
    shutdown.cancel();
    task.await?;
    Ok(())
}
