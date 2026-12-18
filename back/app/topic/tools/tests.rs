use super::*;
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_topic_reads_are_bounded_by_live_function_policy_and_the_exact_account() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut db = pool.begin().await.unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let fixture = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',TRUE) RETURNING id",
    )
    .bind(format!("topic-mcp-{fixture}@example.invalid"))
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES($1,'N') RETURNING id")
            .bind(format!("Topic read {fixture}"))
            .fetch_one(&mut *db)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,first_name,last_name,code,agent_driver)
         VALUES($1,$2,'Synthetic','Agent',$3,'internal') RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(format!("mcp-topic-{fixture}"))
    .fetch_one(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema) VALUES('topic','Topics','','{}')
         ON CONFLICT(code) DO NOTHING",
    ).execute(&mut *db).await.unwrap();
    let service: i32 = sqlx::query_scalar("SELECT id FROM services WHERE code='topic'")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    assert!(!authorize(&mut db, agent, Operation::List).await.unwrap());
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active,singleton_key)
         VALUES($1,$2,TRUE,NULL) RETURNING id",
    )
    .bind(agent)
    .bind(service)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let topic = Uuid::new_v4();
    let topic_title = format!("Synthetic Topic {topic}");
    sqlx::query("INSERT INTO topics(id,title,description) VALUES($1,$2,'A fixture')")
        .bind(topic)
        .bind(&topic_title)
        .execute(&mut *db)
        .await
        .unwrap();
    let linked = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,label,objective,ai,cost,topic_id,agent_id) VALUES($1,'Workbench','Synthetic\nobjective',TRUE,0,$2,$3), (gen_random_uuid(),'Other','Private',TRUE,0,$2,NULL)")
        .bind(linked).bind(topic).bind(agent).execute(&mut *db).await.unwrap();
    let page = execute(
        &mut db,
        agent,
        Operation::List,
        json!({"search":topic_title}),
    )
    .await
    .unwrap();
    assert_eq!(page["total"], 1);
    assert_eq!(
        page["items"][0]["resource_uri"],
        format!("galaris://topic/{topic}")
    );
    let items = execute(
        &mut db,
        agent,
        Operation::Items,
        json!({"topic_id":topic,"item_type":" Work "}),
    )
    .await
    .unwrap();
    assert_eq!(items["total"], 1);
    assert_eq!(items["items"][0]["item_id"], json!(linked));
    assert_eq!(items["items"][0]["topic_id"], json!(topic));
    assert_eq!(items["items"][0]["preview"], "Synthetic objective");
    assert_eq!(
        execute(
            &mut db,
            agent,
            Operation::Items,
            json!({"topic_id":topic,"offset":1})
        )
        .await
        .unwrap()["items"],
        json!([])
    );
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'topic_list',TRUE,'ask')",
    )
    .bind(connection)
    .execute(&mut *db)
    .await
    .unwrap();
    assert!(!authorize(&mut db, agent, Operation::List).await.unwrap());
    assert_eq!(
        execute(&mut db, agent, Operation::List, json!({})).await,
        Err(InferenceError::Forbidden)
    );
    assert!(authorize(&mut db, agent, Operation::Items).await.unwrap());
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active,singleton_key) VALUES($1,$2,TRUE,NULL)",
    )
    .bind(agent)
    .bind(service)
    .execute(&mut *db)
    .await
    .unwrap();
    assert!(!authorize(&mut db, agent, Operation::Items).await.unwrap());
    db.rollback().await.unwrap();
}
