use super::*;
use crate::app::process::{run_router::tests::seed_run, sharing_router::tests::user};
use sqlx::{Acquire, PgPool};

pub(in crate::app::process) async fn fixture(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    attempt: Uuid,
    service: &str,
) -> Result<(), sqlx::Error> {
    let request = json!({"method":"POST","path":"synthetic"});
    let launcher: i32 =
        sqlx::query_scalar("SELECT launcher_agent_id FROM process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&mut *db)
            .await?;
    let graph = json!({"schema_version":"galaris.bpmn/v2","actors":[
        {"id":"_launching_agent","kind":"agent","agent_id":launcher},
        {"id":"_agent_manager","kind":"human"}],"execution_agent_id":null,
        "variables":[{"name":"method","type":"string","nullable":false}],
        "nodes":[{"id":"start","kind":"start","inputs":[],"outputs":[],"config":{},"body":null},
                 {"id":"api","kind":"rest","inputs":[],"outputs":["method"],"body":null,
                  "config":{"service_code":service,"request":request,"external_output":{"method":{"$expr":"result.body.method"}}}},
                 {"id":"end","kind":"end","inputs":[],"outputs":["method"],"config":{},"body":null}],
        "flows":[{"id":"a","source":"start","target":"api","condition":null},
                 {"id":"b","source":"api","target":"end","condition":null}]});
    let native = json!({"schema":1,"status":"running","initialized":true,"paused":false,"breakpoints":[],"frontier_sequence":2});
    let state = json!({"data_initialized":true,"data_writers":{},"integrations":{},"integration_results":{}});
    sqlx::query("UPDATE public.process_runs SET status='running',started_at=clock_timestamp(),finished_at=NULL,output=NULL,
         engine_metadata=jsonb_build_object('native',$2::jsonb),data='{}',data_revision=1,execution_state=$3,
         launch_snapshot=launch_snapshot||jsonb_build_object('definition',coalesce(launch_snapshot->'definition','{}')||
            jsonb_build_object('graph',$4::jsonb)) WHERE id=$1")
        .bind(run).bind(native).bind(state).bind(graph).execute(&mut *db).await?;
    let start = Uuid::new_v4();
    let context = json!({"body_path":[],"forks":[],"values":{"data":{},"results":{},"files":[],"input":{}},
        "incoming_flow":"a","token_predecessors":[start],"integration_baseline":{},"input_files":[]});
    sqlx::query("INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,admission_order,status,context,started_at,finished_at)
        VALUES ($1,$2,'start',$1::uuid::text,1,'success','{}',clock_timestamp(),clock_timestamp()),
        ($3,$2,'api',$3::uuid::text,2,'waiting',$4,clock_timestamp(),NULL)")
        .bind(start).bind(run).bind(node).bind(context).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,receipt)
        VALUES ($1,$2,1,'rest_ready',$3)",
    )
    .bind(attempt)
    .bind(node)
    .bind(json!({"request":request}))
    .execute(db)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_legacy_rest_graph_preserves_fences_and_uncertain_effects()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let marker = format!("legacy-{}", Uuid::new_v4().simple());
    let owner = user(&pool, &marker, true).await.0;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,$2,id,'Synthetic','Legacy' FROM title RETURNING id",
    )
    .bind(&marker)
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,label,ai,cost,agent_id) VALUES($1,'Legacy fixture',false,0,$2)",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await?;
    let (_, run) = seed_run(&pool, agent, work, true).await;
    let mut tx = pool.begin().await?;
    let node = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    fixture(&mut tx, run, node, attempt, "synthetic").await?;
    assert!(eligible(&mut tx, run, attempt).await?);
    for invalid in [
        "UPDATE process_runs SET launch_snapshot=jsonb_set(launch_snapshot,'{definition,graph,actors,0,agent_id}','-1') WHERE id=$1",
        "UPDATE process_runs SET launch_snapshot=jsonb_set(launch_snapshot,'{definition,graph,nodes,2,end_event}',to_jsonb('signal'::text)) WHERE id=$1",
        "UPDATE process_runs SET launch_snapshot=jsonb_set(launch_snapshot,'{definition,graph,flows,1,condition}',to_jsonb('other'::text)) WHERE id=$1",
        "UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,lease_until}',to_jsonb(now()+interval '1 hour')) WHERE id=$1",
        "UPDATE process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,paused}','true') WHERE id=$1",
        "UPDATE process_runs SET status='cancelled' WHERE id=$1",
        "UPDATE process_node_runs SET context='{}' WHERE run_id=$1",
    ] {
        let mut save = tx.begin().await?;
        sqlx::query(invalid).bind(run).execute(&mut *save).await?;
        assert!(!eligible(&mut save, run, attempt).await?);
        assert!(!finish(&mut save, run, attempt, Some("node_failed")).await?);
        save.rollback().await?;
    }
    for (state, error, expected) in [
        ("started", "effect_outcome_unknown", "cancelling"),
        ("returned", "rest_http_error", "error"),
        ("cancelled", "cancelled", "cancelled"),
    ] {
        let mut save = tx.begin().await?;
        if state == "cancelled" {
            sqlx::query("UPDATE process_runs SET status='cancelling' WHERE id=$1")
                .bind(run)
                .execute(&mut *save)
                .await?;
        }
        let receipt = if state == "returned" {
            json!({"output":{"status_code":403}})
        } else {
            json!({"lease_until":"2000-01-01T00:00:00Z"})
        };
        sqlx::query("UPDATE process_node_attempts SET status=$2,receipt=$3 WHERE id=$1")
            .bind(attempt)
            .bind(state)
            .bind(&receipt)
            .execute(&mut *save)
            .await?;
        assert!(finish(&mut save, run, attempt, Some(error)).await?);
        assert!(!finish(&mut save, run, attempt, Some(error)).await?);
        let observed:(String,String,Value,bool)=sqlx::query_as("SELECT r.status,a.status,a.receipt,r.finished_at IS NULL
            FROM process_runs r JOIN process_node_runs n ON n.run_id=r.id JOIN process_node_attempts a ON a.node_run_id=n.id WHERE a.id=$1")
            .bind(attempt).fetch_one(&mut *save).await?;
        assert_eq!(
            observed,
            (expected.into(), state.into(), receipt, state == "started")
        );
        save.rollback().await?;
    }
    let patch = json!({"method":{"type":"string","value":"POST"}});
    sqlx::query("UPDATE process_node_attempts SET status='completed',receipt=$2,finished_at=clock_timestamp() WHERE id=$1")
        .bind(attempt).bind(&patch).execute(&mut *tx).await?;
    assert!(!finish(&mut tx, run, attempt, None).await?);
    let command = format!("activity:{node}");
    let execution = json!({"data_initialized":true,"integrations":{(command.clone()):"a".repeat(64)},
      "integration_results":{(command):{"revision":2}},"data_writers":{"method":node}});
    sqlx::query("UPDATE process_runs SET data_revision=2,data=$2,execution_state=$3 WHERE id=$1")
        .bind(run)
        .bind(&patch)
        .bind(execution)
        .execute(&mut *tx)
        .await?;
    assert!(finish(&mut tx, run, attempt, None).await?);
    assert!(!finish(&mut tx, run, attempt, None).await?);
    let end:(Value,Value,Value)=sqlx::query_as("SELECT r.output,n.output,n.context FROM process_runs r JOIN process_node_runs n ON n.run_id=r.id
        WHERE r.id=$1 AND n.node_key='end' AND r.status='success' AND n.status='success'").bind(run).fetch_one(&mut *tx).await?;
    assert_eq!(end.0, patch);
    assert_eq!(end.1, patch);
    assert_eq!(end.2["token_predecessors"], json!([node]));
    assert_eq!(end.2["data_predecessors"], json!([node]));
    tx.rollback().await?;
    Ok(())
}
