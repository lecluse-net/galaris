use super::*;
use crate::app::process::{run_router::tests::seed_run, sharing_router::tests::user};
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_rest_recovery_never_replays_started_requests()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let marker = format!("rest-{}", Uuid::new_v4().simple());
    let owner = user(&pool, &marker, true).await.0;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (
        INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,$2,id,'Synthetic','REST' FROM title RETURNING id",
    )
    .bind(&marker)
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'REST fixture',false,0,$2)",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await?;
    let (_, run) = seed_run(&pool, agent, work, true).await;
    // Keep every synthetic active intent private to this transaction.
    let mut tx = pool.begin().await?;
    let node = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let request = json!({"method":"POST","path":"synthetic","json_body":null});
    let token = Uuid::new_v4().simple().to_string();
    let claim = json!({"request":request,"worker_token":token,"lease_until":"2001-01-02T03:04:05.001000+00:00"});
    let graph = json!({"schema_version":"galaris.bpmn/v2","nodes":[{"id":"api","kind":"rest","config":{"service_code":"synthetic"}}]});
    sqlx::query("UPDATE public.process_runs SET status='running',engine_metadata=$2,launch_snapshot=$3 WHERE id=$1")
        .bind(run).bind(json!({"native":{"status":"running","initialized":true}}))
        .bind(json!({"definition":{"graph":graph}})).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status)
         VALUES($1,$2,'api','synthetic','waiting')",
    )
    .bind(node)
    .bind(run)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,receipt)
         VALUES($1,$2,1,'started',$3)",
    )
    .bind(attempt)
    .bind(node)
    .bind(&claim)
    .execute(&mut *tx)
    .await?;
    let pending = |attempt| json!({"native_rest":attempt});
    sqlx::query("UPDATE process_node_runs SET context=$2 WHERE id=$1")
        .bind(node).bind(pending(attempt)).execute(&mut *tx).await?;
    assert!(recover(&mut tx, Some(run)).await?.is_some());
    assert!(page(&mut tx, None, 4, Some(run), &[attempt]).await?.is_empty());
    assert_eq!(page(&mut tx, None, 4, Some(run), &[]).await?[0].id, attempt);
    assert!(advance(&mut tx, attempt, None).await?.is_none());
    assert!(page(&mut tx, None, 4, Some(run), &[]).await?.is_empty());
    assert!(recover(&mut tx, Some(run)).await?.is_none());
    let saved: (String, Value, bool) = sqlx::query_as(
        "SELECT a.status,a.receipt,n.context->'rest_uncertain'='true'::jsonb
         FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id WHERE a.id=$1",
    ).bind(attempt).fetch_one(&mut *tx).await?;
    assert_eq!(saved, ("started".into(), claim, true));
    tx.rollback().await
}
