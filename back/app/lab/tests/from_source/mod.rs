use super::*;
use crate::app::lab::routes::tests::{reader, serve};
use sqlx::PgPool;

type Error = Box<dyn std::error::Error>;

async fn fixture(mechanism: &str) -> Result<(PgPool, String, i32, Uuid), Error> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (token, assignment) = reader(
        &pool,
        &format!("{}_EVALUATION_EDIT", mechanism.to_uppercase()),
    )
    .await;
    let agent:i32=sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Lab fixture','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT a.user_id,t.id,$2,'Lab','Source' FROM assignments a CROSS JOIN title t WHERE a.id=$1 RETURNING id")
         .bind(assignment).bind(format!("lab-{}",Uuid::new_v4().simple())).fetch_one(&pool).await?;
    let dataset = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,$2,$3)")
        .bind(dataset)
        .bind(mechanism)
        .bind(format!("Import {dataset}"))
        .execute(&pool)
        .await?;
    Ok((pool, token, agent, dataset))
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_from_source_freezes_scoped_journal_window() -> Result<(), Error> {
    let (pool, token, agent, dataset) = fixture("topic_classification").await?;
    let (guest, _) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "TOPIC_CLASSIFICATION_EVALUATION_ACCESS").await;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let target = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,
            direction,room_id,user_id,text,created_at)
         SELECT gen_random_uuid(),$1,'internal','old-'||i,'inbound','garden','guest','Question '||i,
            now()-interval '1 minute'*i FROM generate_series(1,11) i",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,
            direction,room_id,user_id,text,reply_to,created_at) VALUES
         ($1,$2,'internal','answer','outbound','garden',NULL,'Answer','old-1',now()),
         (gen_random_uuid(),$2,'internal','other','inbound','kitchen','guest','Foreign',NULL,now()-interval '1 second'),
         (gen_random_uuid(),$2,'internal','future','inbound','garden','guest','Later',NULL,now()+interval '1 second')")
        .bind(target).bind(connection).execute(&mut *tx).await?;
    sqlx::query("WITH topic AS (INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Garden') RETURNING id)
        INSERT INTO work(id,label,agent_id,status,ai,cost,topic_id,messenger_connection_id,message_group_id,created_at)
        SELECT gen_random_uuid(),'Prior',$1,'SUCCESS',false,0,id,$2,'garden',now()-interval '2 hours' FROM topic")
        .bind(agent).bind(connection).execute(&mut *tx).await?;
    tx.commit().await?;
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let url = format!("{endpoint}/topic_classification/datasets/{dataset}/cases/from-source");
    let send = |token: &str, input: Value| client.post(&url).bearer_auth(token).json(&input).send();
    let body = json!({"call_id":target});
    assert_eq!(
        send(&guest, body.clone()).await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&viewer, body.clone()).await?.status(),
        StatusCode::FORBIDDEN
    );
    for invalid in [
        json!({"source_id":target,"call_id":Uuid::new_v4()}),
        json!({"source_id":target,"confirmation_token":"invalid"}),
        json!({"source_id":target,"extra":true}),
        json!({}),
    ] {
        assert_eq!(
            send(&token, invalid).await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let response = send(&token, body.clone()).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let case: Value = response.json().await?;
    assert_eq!(case["readiness"], "draft");
    assert_eq!(case["name"], "internal · garden · Answer");
    assert_eq!(case["reference"]["source_id"], json!(target));
    assert_eq!(case["expected_output"]["topics"], json!(vec![""; 12]));
    assert_eq!(case["input_data"]["variable_value"][0], "Question 11");
    assert_eq!(case["input_data"]["variable_value"][11], "Answer");
    assert_eq!(
        case["input_data"]["context"]["initial_topic"]["title"],
        "Garden"
    );
    let last = &case["input_data"]["context"]["message_context"][11];
    assert_eq!(last["sender_agent_id"], agent);
    assert_eq!(last["sender_external_id"], "assistant");
    assert_eq!(last["reply_to_external_id"], "old-1");
    assert_eq!(last["external_message_id"], "answer");
    assert_eq!(
        case["source_capture"]["ecosystem"]["history_truncated"],
        false
    );
    sqlx::query("UPDATE messenger_messages SET deleted_at=now() WHERE id=$1")
        .bind(target)
        .execute(&pool)
        .await?;
    assert_eq!(send(&token, body).await?.status(), StatusCode::NOT_FOUND);
    let saved: Vec<Value> =
        sqlx::query_scalar("SELECT source_capture FROM lab_evaluation_cases WHERE dataset_id=$1")
            .bind(dataset)
            .fetch_all(&pool)
            .await?;
    assert_eq!(saved, vec![case["source_capture"].clone()]);
    shutdown.cancel();
    task.await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_from_source_memory_work_requires_parameter_confirmation() -> Result<(), Error>
{
    let (pool, token, agent, dataset) = fixture("memory_extraction").await?;
    let source = Uuid::new_v4();
    sqlx::query("WITH topic AS (INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Synthetic memory') RETURNING id)
        INSERT INTO work(id,label,objective,status,agent_id,ai,cost,topic_id)
        SELECT $1,'Synthetic','Short responses please','SUCCESS',$2,false,0,id FROM topic")
        .bind(source).bind(agent).execute(&pool).await?;
    let (endpoint, shutdown, task) = serve(&pool).await;
    let url = format!("{endpoint}/memory_extraction/datasets/{dataset}/cases/from-source");
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let send = |value: Value| client.post(&url).bearer_auth(&token).json(&value).send();
    let mut body = json!({"source_id":source});
    let response = send(body.clone()).await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let conflict: Value = response.json().await?;
    assert_eq!(conflict["detail"]["code"], "dataset_parameters_mismatch");
    body["confirmation_token"] = conflict["detail"]["confirmation_token"].clone();
    let response = send(body).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let case: Value = response.json().await?;
    assert_eq!(case["source_work_id"], json!(source));
    assert_eq!(case["readiness"], "draft");
    assert_eq!(
        case["input_data"]["variable_value"]["work_trace"]["objective"],
        "Short responses please"
    );
    assert_eq!(case["source_capture"]["input_data"]["source_kind"], "work");
    assert!(case["source_capture"]["parameter_confirmation"]["dataset_revision"].is_number());
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1")
            .bind(dataset)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    let alias = client
        .post(format!(
            "{endpoint}/memory_extraction/datasets/{dataset}/cases/from-work"
        ))
        .bearer_auth(&token)
        .json(&json!({"work_id":source,
            "confirmation_token":conflict["detail"]["confirmation_token"]}))
        .send()
        .await?;
    assert_eq!(alias.status(), StatusCode::CREATED);
    let imported: Value = alias.json().await?;
    assert_eq!(imported["source_work_id"], case["source_work_id"]);
    assert_eq!(imported["input_data"], case["input_data"]);
    assert_eq!(imported["readiness"], "draft");
    shutdown.cancel();
    task.await?;
    Ok(())
}
