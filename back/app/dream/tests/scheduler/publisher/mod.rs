use super::*;
use crate::core::{database, settings::Settings};

#[tokio::test]
#[ignore = "requires a synchronized disposable PostgreSQL database"]
async fn postgres_dream_publisher_fences_replacements_and_counts_replayable_work()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let first = Uuid::new_v4();
    let successor = Uuid::new_v4();
    let mut state = Snapshot::starting();
    state.begin();
    state.finish(Outcome::Work, Duration::from_secs(2));
    sqlx::query("DELETE FROM public.dream_monitoring WHERE id=1")
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        publish(&mut tx, first, Publication::Startup, &state, true).await?,
        Some(false)
    );
    sqlx::query("UPDATE public.dream_monitoring SET pending_requested=true WHERE id=1")
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        publish(&mut tx, first, Publication::Heartbeat, &state, false).await?,
        Some(true)
    );
    let waiting: (Option<Value>, bool) = sqlx::query_as(include_str!("../../../overview.sql"))
        .bind(3_i32)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(waiting, (None, true));
    let baseline = counts(&mut tx).await?;
    assert!(complete(&mut tx, first, Some(baseline.clone())).await?);
    assert!(!complete(&mut tx, first, None).await?);
    let overview: Value = sqlx::query_scalar(include_str!("../../../overview.sql"))
        .bind(5_i32)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(overview["runtime"]["status"], "paused_work_items");
    assert_eq!(overview["runtime"]["cycle_count"], 1);
    assert_eq!(overview["mechanisms"][8]["pending"], baseline[8]["pending"]);
    assert_eq!(
        publish(&mut tx, successor, Publication::Startup, &state, true).await?,
        Some(false)
    );
    state.stop();
    assert_eq!(
        publish(&mut tx, first, Publication::Heartbeat, &state, true).await?,
        None
    );
    sqlx::query("UPDATE public.dream_monitoring SET pending_requested=true WHERE id=1")
        .execute(&mut *tx)
        .await?;
    // A displaced publisher must neither overwrite nor erase the last
    // successful counts while a fresh reading is in progress.
    assert!(!complete(&mut tx, first, Some(json!([]))).await?);
    let current: (bool, Value, bool) = sqlx::query_as(
        "SELECT pending_requested,pending,pending_at IS NOT NULL
 FROM public.dream_monitoring WHERE publisher=$1 AND runtime->>'status'='paused_work_items'",
    )
    .bind(successor)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(current, (true, baseline.clone(), true));
    let standby = Uuid::new_v4();
    let running = Snapshot::starting();
    assert_eq!(
        publish(&mut tx, standby, Publication::Standby, &running, true).await?,
        None
    );
    sqlx::query("UPDATE public.dream_monitoring SET published_at=clock_timestamp()-interval '11 seconds' WHERE id=1")
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        publish(&mut tx, standby, Publication::Standby, &running, true).await?,
        Some(true)
    );
    assert!(!complete(&mut tx, successor, Some(baseline.clone())).await?);
    assert_eq!(
        publish(&mut tx, standby, Publication::Heartbeat, &state, true).await?,
        Some(true)
    );
    // A clean shutdown releases the observation without waiting for expiry.
    let resumed = Uuid::new_v4();
    assert_eq!(
        publish(&mut tx, resumed, Publication::Standby, &running, true).await?,
        Some(true)
    );
    assert_eq!(
        publish(&mut tx, standby, Publication::Heartbeat, &state, true).await?,
        None
    );
    assert!(complete(&mut tx, resumed, None).await?);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT pending_requested FROM public.dream_monitoring WHERE id=1"
        )
        .fetch_one(&mut *tx)
        .await?
    );

    let (agent,user)=sqlx::query_as::<_,(i32,i32)>(
  "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
   usr AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id)
   INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
   SELECT $2,usr.id,title.id,'Ana','Field' FROM title,usr RETURNING id,user_id"
 ).bind(format!("dream-{first}@example.invalid")).bind(format!("dream-{}",first.simple())).fetch_one(&mut *tx).await?;
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO public.topics(id,title) VALUES($1,'Synthetic topic')")
        .bind(topic)
        .execute(&mut *tx)
        .await?;
    let refused = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,status,topic_id,data,deleted_at)
  VALUES($1,'Refusal',$2,$3,false,0,'SUCCESS',$4,'{\"memory_capture\":false}',now())")
 .bind(refused).bind(agent).bind(user).bind(topic).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,status,topic_id,source_work_id)
   VALUES($1,'Eligible',$2,$3,false,0,'SUCCESS',$4,NULL),
         ($5,'No topic',$2,$3,false,0,'ERROR',NULL,NULL),
         (gen_random_uuid(),'Blocked',$2,$3,false,0,'SUCCESS',$4,$6)")
 .bind(first).bind(agent).bind(user).bind(topic).bind(successor).bind(refused).execute(&mut *tx).await?;
    let pending = counts(&mut tx).await?;
    assert_eq!(
        pending[8]["pending"],
        baseline[8]["pending"].as_i64().unwrap() + 1
    );
    assert_eq!(
        pending[5]["pending"],
        baseline[5]["pending"].as_i64().unwrap() + 1
    );
    sqlx::query("INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status,prepared_payload)
    VALUES($1,'memory.extract_work','work',$2,'success',$3),
          ($4,'topic.classify_work','work',$5,'success',$6)")
 .bind(first).bind(first.to_string()).bind(json!({"decision":{"operations":[{}]}}))
 .bind(successor).bind(successor.to_string()).bind(json!({"decision":{"action":"reuse"}})).execute(&mut *tx).await?;
    assert_eq!(counts(&mut tx).await?, pending);
    sqlx::query("UPDATE public.dream_receipts SET prepared_payload=$1 WHERE id IN ($2,$3)")
    .bind(json!({"decision":{"action":"create","operations":[{}]},"creation_mode":"propose","application":{"operations":[{}]}}))
    .bind(first).bind(successor).execute(&mut *tx).await?;
    let completed = counts(&mut tx).await?;
    assert_eq!(completed[8], baseline[8]);
    assert_eq!(completed[5], baseline[5]);
    // Work remains eligible for resource indexing independently of extraction.
    assert_eq!(completed[12], pending[12]);
    tx.rollback().await?;
    Ok(())
}
