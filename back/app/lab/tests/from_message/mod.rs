use super::*;
use serde_json::Value;
use crate::app::{
    lab::routes::tests::{reader, serve},
    inference::transport::provider_transport,
};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_topic_range_import_freezes_the_preview_under_live_management_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?;
    let pool = sqlx::PgPool::connect(&url).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_EDIT").await;
    let (other, _) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_ACCESS").await;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Lab range','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT a.user_id,t.id,$2,'Synthetic','Agent' FROM assignments a CROSS JOIN title t
         WHERE a.id=$1 RETURNING id",
    )
    .bind(assignment)
    .bind(format!("range-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let dataset = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'topic_classification',$2)")
        .bind(dataset).bind(format!("Synthetic range {dataset}")).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,
            direction,room_id,user_id,text,created_at) VALUES
         (gen_random_uuid(),$1,'internal','source-secret','inbound','garden','guest','First','2026-03-01 22:00Z'),
         (gen_random_uuid(),$1,'internal','reply','outbound','garden',NULL,'Answer','2026-03-01 22:02Z'),
         (gen_random_uuid(),$1,'internal','stranger','inbound','garden','other','Excluded','2026-03-01 22:01Z'),
         (gen_random_uuid(),$1,'internal','elsewhere','outbound','other',NULL,'Excluded','2026-03-01 22:01Z')",
    ).bind(connection).execute(&pool).await?;
    sqlx::query(
        "WITH topic AS (INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Garden') RETURNING id)
         INSERT INTO work(id,label,agent_id,status,ai,cost,topic_id,created_at,messenger_connection_id,messages)
         SELECT gen_random_uuid(),'Synthetic topic',$1,'SUCCESS',true,0,id,'2026-04-21 22:01Z',$2,
                '[{\"external_message_id\":\"source-secret\"}]'::jsonb FROM topic",
    ).bind(agent).bind(connection).execute(&pool).await?;
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let path =
        format!("{endpoint}/topic-classification/datasets/{dataset}/cases/from-message-range");
    let post =
        |bearer: &str, data: &Value| client.post(&path).bearer_auth(bearer).json(data).send();
    let range = json!({"agent_id":agent,"connection_id":connection,"user_id":"guest",
        "date_from":"2026-03-02T00:00:00+02:00","date_to":"2026-03-02T00:02:00+02:00"});
    assert_eq!(post(&viewer, &range).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(post(&other, &range).await?.status(), StatusCode::NOT_FOUND);
    let mut invalid = range.clone();
    invalid["date_from"] = json!("2026-03-02T00:00:00");
    assert_eq!(
        post(&editor, &invalid).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut empty = range.clone();
    empty["user_id"] = json!("absent");
    assert_eq!(
        post(&editor, &empty).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let preview: Value = client
        .get(format!("{endpoint}/topic-classification/message-preview"))
        .bearer_auth(&editor)
        .query(&[
            ("agent_id", agent.to_string()),
            ("connection_id", connection.to_string()),
            ("user_id", "guest".to_owned()),
            ("date_from", "2026-03-02T00:00:00+02:00".to_owned()),
            ("date_to", "2026-03-02T00:02:00+02:00".to_owned()),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let reply = post(&editor, &range).await?;
    assert_eq!(reply.status(), StatusCode::CREATED);
    let case: Value = reply.json().await?;
    assert_eq!(case["readiness"], "draft");
    assert_eq!(
        case["name"],
        "Synthetic Agent · guest · 2026-03-02 → 2026-03-02"
    );
    assert_eq!(case["expected_output"], json!({"topics":["Garden",""]}));
    assert_eq!(
        case["input_data"]["variable_value"],
        json!(["First", "Answer"])
    );
    assert_eq!(case["source_capture"]["messages"], preview["messages"]);
    assert_eq!(case["source_capture"]["reference_output_available"], true);
    assert!(!case["source_capture"].to_string().contains("source-secret"));
    assert!(case["source_capture"].get("output").is_none());
    sqlx::query(
        "INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,
            direction,room_id,user_id,text,created_at)
         SELECT gen_random_uuid(),$1,'internal','extra-'||n,'inbound','garden','guest','Extra',
                '2026-03-01 22:01Z' FROM generate_series(1,499) n",
    )
    .bind(connection)
    .execute(&pool)
    .await?;
    let large: Value = post(&editor, &range)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        large["source_capture"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        501
    );
    assert_eq!(
        large["input_data"]["variable_value"]
            .as_array()
            .unwrap()
            .len(),
        501
    );
    let saved: Vec<Value> = client
        .get(format!(
            "{endpoint}/topic_classification/datasets/{dataset}/cases"
        ))
        .bearer_auth(&editor)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(saved.len(), 2);
    assert!(saved.contains(&case) && saved.contains(&large));
    shutdown.cancel();
    task.await?;
    Ok(())
}
