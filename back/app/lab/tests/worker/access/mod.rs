use super::super::claims::claim_next_run;
use super::*;
use serde_json::json;
use sqlx::PgPool;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_worker_claims_charge_the_original_requester_and_recheck_the_exact_action()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test",
    );
    let run = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let user = async |db: &mut PgConnection| {
        sqlx::query_scalar::<_, i32>(
            "INSERT INTO users(email,hashed_password,is_active)
             VALUES(gen_random_uuid()::text||'@example.invalid','synthetic',true) RETURNING id",
        )
        .fetch_one(db)
        .await
    };
    let manager = user(&mut tx).await?;
    let requester = user(&mut tx).await?;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,$2,'Synthetic','Analyst' FROM title RETURNING id",
    )
    .bind(manager)
    .bind(format!("lab-{}", run.simple()))
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
         VALUES('lab','Lab','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active,singleton_key)
         SELECT $1,id,true,0 FROM services WHERE code='lab'
         ON CONFLICT(agent_id,service_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'lab_run_start',true,NULL),($1,'lab_run_resume',true,'ask'),
               ($1,'lab_run_rejudge',false,'disabled'),($1,'lab_run_get',true,'enabled')
         ON CONFLICT(connection_id,capability_kind,function_name)
         DO UPDATE SET enabled=excluded.enabled,state=excluded.state",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    assert!(authorized(&mut tx, Some(agent), "").await?);
    for action in ["lab_run_resume", "lab_run_rejudge", "lab_run_get"] {
        assert!(!authorized(&mut tx, Some(agent), action).await?);
    }
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,agent_id,label,status,ai,cost,requester_user_id,source_work_id,deleted_at)
         VALUES($1,$3,'Root','SUCCESS',true,0,$4,NULL,now()),
               ($2,$3,'Delegated','SUCCESS',true,0,$5,$1,NULL)"
    ).bind(root).bind(child).bind(agent).bind(requester).bind(manager).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO llm_user_budgets(user_id,monthly_limit) VALUES($1,0)
                 ON CONFLICT(user_id) DO UPDATE SET monthly_limit=0",
    )
    .bind(requester)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "WITH d AS (INSERT INTO lab_evaluation_datasets(id,mechanism,name)
            VALUES(gen_random_uuid(),'planner',$1) RETURNING id)
         INSERT INTO lab_evaluation_runs(id,dataset_id,requester_agent_id,requester_action,
            requester_work_id,created_by,total_cases,case_snapshots)
         SELECT $2,d.id,$3,'lab_run_start',$4,$5,1,$6 FROM d",
    )
    .bind(format!("Synthetic billing {run}"))
    .bind(run)
    .bind(agent)
    .bind(child)
    .bind(manager)
    .bind(json!([{"id":Uuid::new_v4()}]))
    .execute(&mut *tx)
    .await?;
    // The human creator precedes a delegated Work's requester.
    assert_eq!(budget_user(&mut tx, run).await?, Some(manager));
    assert!(!budget_blocked(&mut tx, run).await?);
    sqlx::query("UPDATE lab_evaluation_runs SET created_by=NULL WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    assert_eq!(budget_user(&mut tx, run).await?, Some(requester));
    tx.commit().await?;

    let claim = || claim_next_run(&pool, Some(run));
    assert_eq!(claim().await?.processed, 0);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT status='queued' AND lease_token IS NULL AND lease_expires_at>now() AND stop_reason IS NULL
         FROM lab_evaluation_runs WHERE id=$1"
    ).bind(run).fetch_one(&pool).await?);
    // A credit or increased limit makes the paused run eligible again.
    sqlx::query("UPDATE llm_user_budgets SET monthly_limit=10 WHERE user_id=$1")
        .bind(requester)
        .execute(&pool)
        .await?;
    let expire = || {
        sqlx::query("UPDATE lab_evaluation_runs SET lease_expires_at=now() WHERE id=$1")
            .bind(run)
            .execute(&pool)
    };
    expire().await?;
    assert!(claim().await?.work.is_some());
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    expire().await?;
    let revoked = claim().await?;
    assert!(revoked.work.is_none());
    assert_eq!(revoked.processed, 1);
    assert_eq!(
        sqlx::query_as::<_, (String, String)>(
            "SELECT status,stop_reason FROM lab_evaluation_runs WHERE id=$1"
        )
        .bind(run)
        .fetch_one(&pool)
        .await?,
        ("cancelled".into(), "authorization_revoked".into())
    );
    Ok(())
}
