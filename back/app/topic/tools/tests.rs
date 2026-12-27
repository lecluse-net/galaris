use super::*;
use crate::app::{services::native_capabilities::TopicChange, topic::change};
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
    let tail = execute(
        &mut db,
        agent,
        Operation::List,
        json!({"search":topic_title,"offset":1}),
    )
    .await
    .unwrap();
    assert_eq!(tail["items"], json!([]));
    assert_eq!(tail["total"], 1);
    assert_eq!(tail["available_months"], page["available_months"]);

    let extended = format!("{}-{}", "x".repeat(510), topic);
    sqlx::query("UPDATE topics SET description=$2 WHERE id=$1")
        .bind(topic)
        .bind(&extended)
        .execute(&mut *db)
        .await
        .unwrap();
    let long = execute(
        &mut db,
        agent,
        Operation::List,
        json!({"search":extended,"limit":501}),
    )
    .await
    .unwrap();
    assert_eq!(long["items"][0]["id"], json!(topic));
    assert!(
        execute(
            &mut db,
            agent,
            Operation::List,
            json!({"search":"bad\0text"})
        )
        .await
        .is_err()
    );
    assert!(
        execute(&mut db, agent, Operation::List, json!({"limit":0}))
            .await
            .is_err()
    );
    let second = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,objective,ai,cost,topic_id,agent_id)
         VALUES($1,'Second work','Batch transfer',true,0,$2,$3)",
    )
    .bind(second)
    .bind(topic)
    .bind(agent)
    .execute(&mut *db)
    .await
    .unwrap();
    let request = json!({
        "source_topic_id":topic,"title":"Synthetic split",
        "items":[{"item_type":"work","item_id":linked},{"item_type":"work","item_id":second}]
    });
    let before = change::snapshot(&mut db, agent, user, TopicChange::Split, &request).await.unwrap();
    assert_eq!(before["eligible"], true);
    let result = change::apply(&mut db, agent, user, TopicChange::Split, &request).await.unwrap();
    assert_eq!(result["reassigned_work_items"], 2);
    let after = change::snapshot(&mut db, agent, user, TopicChange::Split, &request).await.unwrap();
    assert_eq!(after["eligible"], false);
    assert_eq!(after["destination"]["id"], result["topic"]["id"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.work WHERE topic_id=$1 AND agent_id IS NULL")
            .bind(topic)
            .fetch_one(&mut *db)
            .await
            .unwrap(),
        1,
    );
    let extra: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO public.work(id,label,objective,ai,cost,topic_id,agent_id)
         SELECT gen_random_uuid(),'Extra work',repeat('x',4001)||' ending',true,0,$1,$2
         FROM generate_series(1,501) RETURNING id",
    )
    .bind(topic)
    .bind(agent)
    .fetch_all(&mut *db)
    .await
    .unwrap();
    let items = execute(
        &mut db,
        agent,
        Operation::Items,
        json!({"topic_id":topic,"item_type":"work","limit":501}),
    )
    .await
    .unwrap();
    assert_eq!(items["items"].as_array().unwrap().len(), extra.len());
    assert!(
        items["items"][500]["preview"]
            .as_str()
            .unwrap()
            .ends_with(" ending")
    );
    let selected: Vec<_> = extra
        .iter()
        .map(|id| json!({"item_type":"work","item_id":id}))
        .collect();
    let split = json!({"source_topic_id":topic,"title":"Extended split","items":selected});
    let before = change::snapshot(&mut db, agent, user, TopicChange::Split, &split)
        .await
        .unwrap();
    assert_eq!(before["eligible"], true);
    let result = change::apply(&mut db, agent, user, TopicChange::Split, &split)
        .await
        .unwrap();
    assert_eq!(result["reassigned_work_items"], 501);
    let moved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.work WHERE id=ANY($1) AND topic_id::text=$2 AND agent_id=$3",
    )
    .bind(&extra)
    .bind(result["topic"]["id"].as_str().unwrap())
    .bind(agent)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    assert_eq!(moved, 501);
    change::verify_created(&mut db, &result["topic"])
        .await
        .unwrap();
    sqlx::query(
        "UPDATE topics SET description='Edited later', revision=revision+1 WHERE id::text=$1",
    )
    .bind(result["topic"]["id"].as_str().unwrap())
    .execute(&mut *db)
    .await
    .unwrap();
    change::verify_created(&mut db, &result["topic"])
        .await
        .unwrap();
    let mut forged = result["topic"].clone();
    forged["memory_item_id"] = json!(Uuid::new_v4());
    assert!(change::verify_created(&mut db, &forged).await.is_err());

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
