use super::*;
use crate::app::lab::routes::tests::{reader, serve};
use serde_json::Value;
use sqlx::PgPool;

pub(in crate::app::lab) async fn source(pool: &PgPool, assignment: i32) -> Uuid {
    let work = Uuid::new_v4();
    sqlx::query(
        "WITH title AS (
             INSERT INTO titles(label,gender) VALUES ('Synthetic Lab','X') RETURNING id
         ), agent AS (
             INSERT INTO agents(user_id,title_id,code,first_name,last_name)
             SELECT a.user_id,t.id,$2,'Synthetic','Lab' FROM assignments a CROSS JOIN title t
             WHERE a.id=$1 RETURNING id
         )
         INSERT INTO work(id,label,objective,agent_id,status,ai,cost,revision)
         SELECT $3,'Synthetic source','Plan a report',id,'EXEC',true,0,3 FROM agent",
    )
    .bind(assignment)
    .bind(format!("lab-{}", work.simple()))
    .bind(work)
    .execute(pool)
    .await
    .unwrap();
    work
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_dispatcher_from_work_checks_live_scope_and_freezes_confirmed_capture()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let (other, second) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "DISPATCHER_EVALUATION_ACCESS").await;
    let work = source(&pool, assignment).await;
    let dataset = Uuid::new_v4();
    let planner = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name)
         VALUES($1,'dispatcher','Routing'),($2,'planner','Planning')",
    )
    .bind(dataset)
    .bind(planner)
    .execute(&pool)
    .await?;
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let post = |user: &str, id: Uuid, body: &Value| {
        client
            .post(format!(
                "{endpoint}/dispatcher/datasets/{id}/cases/from-work"
            ))
            .bearer_auth(user)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
    };
    let mut request = json!({"work_id":work,"name":"  Frozen decision  "});
    assert_eq!(
        post(&viewer, dataset, &request).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&other, dataset, &request).await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(&editor, planner, &request).await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(&editor, dataset, &request).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let first = format!("{} preserved", "é".repeat(10_001));
    let messages: Vec<Value> = (0..21)
        .map(|id| {
            let text = if id == 0 { first.as_str() } else { "Hello" };
            json!({"id":id,"text":text,"private":"hidden-field",
        "sender":{"id":"guest","display_name":"Guest","email":"hidden-field"}})
        })
        .collect();
    sqlx::query(
        "UPDATE work SET dispatch_result=$2, messages=$3, data=$4 WHERE id=$1",
    )
    .bind(work)
    .bind(json!({"prompt":"Route this","system_prompt":"Original instructions","driver_code":"internal",
        "private":"hidden-field","decision":{"route":"EXEC","private":"hidden-field","reasoning":"Short reply","language":"en"}}))
    .bind(json!(messages))
    .bind(json!({"language":"en","private":"hidden-field"}))
    .execute(&pool).await?;
    for _ in 0..2 {
        let response = post(&editor, dataset, &request).await?;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let conflict: Value = response.json().await?;
        assert_eq!(conflict["detail"]["code"], "dataset_parameters_mismatch");
        assert!(!conflict.to_string().contains("hidden-field"));
        let previous = request["confirmation_token"].take();
        request["confirmation_token"] = conflict["detail"]["confirmation_token"].clone();
        assert_ne!(previous, request["confirmation_token"]);
        if previous.is_null() {
            sqlx::query("UPDATE work SET objective='Revised report',revision=4 WHERE id=$1")
                .bind(work)
                .execute(&pool)
                .await?;
        }
    }
    let response = post(&editor, dataset, &request).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let case: Value = response.json().await?;
    assert_eq!(case["source_work_id"], json!(work));
    assert_eq!(case["source_work_revision"], 4);
    assert_eq!(case["name"], "Frozen decision");
    assert_eq!(case["readiness"], "draft");
    assert_eq!(case["expected_output"]["route"], "EXEC");
    assert_eq!(case["expected_output"]["effort"], "standard");
    assert_eq!(case["expected_output"]["organization"], "direct");
    assert_eq!(case["input_data"]["variable_value"], "Revised report");
    let context = &case["input_data"]["context"]["messages"];
    assert_eq!(context.as_array().unwrap().len(), messages.len());
    assert_eq!(context[0]["text"], first);
    for (index, item) in context.as_array().unwrap().iter().enumerate() {
        assert_eq!(item["id"], index.to_string());
    }
    assert_eq!(context, &case["source_capture"]["input_data"]["messages"]);
    assert_eq!(
        case["source_capture"]["input_data"]["data"],
        json!({"language":"en"})
    );
    assert_eq!(case["source_capture"]["prompts"]["prompt"], "Route this");
    assert!(!case.to_string().contains("hidden-field"));
    sqlx::query(
        "UPDATE agents SET user_id=(SELECT user_id FROM assignments WHERE id=$1)
         WHERE id=(SELECT agent_id FROM work WHERE id=$2)",
    )
    .bind(second)
    .bind(work)
    .execute(&pool)
    .await?;
    assert_eq!(
        post(&editor, dataset, &request).await?.status(),
        StatusCode::NOT_FOUND
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1")
            .bind(dataset)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    shutdown.cancel();
    task.await?;
    Ok(())
}
