use std::time::Duration;

use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::oneshot;

use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_topic_assignment_serializes_with_topic_merge() {
    let pool = PgPoolOptions::new()
        .max_connections(5)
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
    let fixture = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("topic-merge-{fixture}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents (code,user_id,title_id,first_name,last_name)
         VALUES ($1,$2,$3,'Synthetic','Operator') RETURNING id",
    )
    .bind(format!("topic-merge-{fixture}"))
    .bind(user)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let source = Uuid::new_v4();
    let target = Uuid::new_v4();
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO topics(id,title) VALUES($1,'Synthetic source'),($2,'Synthetic target')",
    )
    .bind(source)
    .bind(target)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO work(id,agent_id,topic_id,label,ai,cost)
         VALUES($1,$2,$3,'Synthetic Work being reclassified',false,0)",
    )
    .bind(work)
    .bind(agent)
    .bind(source)
    .execute(&pool)
    .await
    .unwrap();
    let mut merger = pool.begin().await.unwrap();
    let locked: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM topics WHERE id=ANY($1) ORDER BY id FOR NO KEY UPDATE")
            .bind(&[source, target][..])
            .fetch_all(&mut *merger)
            .await
            .unwrap();
    assert_eq!(locked.len(), 2);

    let (observed, backend) = oneshot::channel();
    let writer_pool = pool.clone();
    let scope = Scope {
        user,
        global: false,
    };
    let writer = tokio::spawn(async move {
        let mut tx = writer_pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        observed.send(pid).unwrap();
        let patch =
            serde_json::from_value(json!({"expected_revision":1, "topic_id":target})).unwrap();
        let result = apply(&mut tx, scope, work, patch).await;
        tx.rollback().await.unwrap();
        result
    });
    let backend = backend.await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT coalesce((SELECT wait_event_type='Lock' AND query LIKE '%FROM public.topics%'
                 FROM pg_stat_activity WHERE pid=$1),false)",
            )
            .bind(backend)
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the Work writer reached the locked target Topic");
    // Previously the editor held Work while waiting for the target Topic.
    // The merger must be able to take the Work row without waiting for it.
    sqlx::query("SELECT id FROM work WHERE id=$1 FOR NO KEY UPDATE NOWAIT")
        .bind(work)
        .fetch_one(&mut *merger)
        .await
        .expect("Topic merge can still lock Work");
    sqlx::query("UPDATE work SET topic_id=$2,revision=revision+1 WHERE id=$1 AND topic_id=$3")
        .bind(work)
        .bind(target)
        .bind(source)
        .execute(&mut *merger)
        .await
        .unwrap();
    merger.commit().await.unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), writer)
            .await
            .expect("the Work editor did not deadlock")
            .unwrap(),
        Err(LaunchError::Conflict)
    ));

    let mut tx = pool.begin().await.unwrap();
    let unchanged =
        serde_json::from_value(json!({"expected_revision":2,"topic_id":target})).unwrap();
    apply(&mut tx, scope, work, unchanged).await.unwrap();
    tx.commit().await.unwrap();
    let actual: (Option<Uuid>, i32) =
        sqlx::query_as("SELECT topic_id,revision FROM work WHERE id=$1")
            .bind(work)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(actual, (Some(target), 2));
}
