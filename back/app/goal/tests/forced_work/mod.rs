use std::time::Duration;

use chrono::{TimeDelta, TimeZone};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;

use super::*;

async fn pool() -> PgPool {
    let pool = PgPoolOptions::new()
        .max_connections(6)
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
    pool
}

async fn agent(pool: &PgPool) -> i32 {
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("forced-goal-{}@example.invalid", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ('Test', 'N') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$2,'Synthetic','Supervisor',$3) RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(format!("goal-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn goal(
    pool: &PgPool,
    agent: i32,
    parent: Option<Uuid>,
    status: &str,
    delay: Option<i32>,
) -> Uuid {
    let document = Uuid::new_v4();
    let goal = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(document)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.documents
            (id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content)
         VALUES ($1,$1,'document','Synthetic Goal tracking','native',$1::uuid::text,
                 'synthetic',$2,'<p>Synthetic tracking</p>')",
    )
    .bind(document)
    .bind(agent)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.goals
            (id,agent_id,parent_goal_id,status,cycle_delay_seconds,title,description,tracking_document_id)
         VALUES ($1,$2,$3,$4::goalstatus,$5,'Synthetic Objective','<p>Synthetic result</p>',$6)",
    )
    .bind(goal)
    .bind(agent)
    .bind(parent)
    .bind(status)
    .bind(delay)
    .bind(document)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    goal
}

async fn cycle(
    pool: &PgPool,
    agent: i32,
    goal: Uuid,
    kind: &str,
    sequence: i32,
) -> (Uuid, Uuid) {
    let work = Uuid::new_v4();
    let cycle = Uuid::new_v4();
    let lease = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO public.work (id,agent_id,goal_id,label,status,ai,cost,data,feedback)
           VALUES ($1,$2,$3,'Synthetic cycle Work','ERROR',true,1.25,
               '{"retention_reasons":["goal_judgement","other_scope"],"receipt":"preserve"}',
               'Synthetic protected outcome')"#,
    )
    .bind(work)
    .bind(agent)
    .bind(goal)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO public.goal_cycles
              (id,goal_id,work_id,sequence,trigger_kind,status,lease_token,lease_owner,
               lease_expires_at,error,evidence,continuation_context)
           VALUES ($1,$2,$3,$4,$5::goalcycletriggerkind,'JUDGING',$6,'synthetic-worker',
                   now() + interval '1 minute','previous error','["incomplete observation"]','old context')"#,
    )
    .bind(cycle)
    .bind(goal)
    .bind(work)
    .bind(sequence)
    .bind(kind)
    .bind(lease)
    .execute(pool)
    .await
    .unwrap();
    (work, cycle)
}

async fn state(pool: &PgPool, cycle: Uuid) -> Value {
    sqlx::query_scalar("SELECT to_jsonb(c) FROM public.goal_cycles c WHERE c.id=$1")
        .bind(cycle)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_force_stop_replays_after_interruption_but_rejects_stale_work_revisions() {
    let pool = pool().await;
    let agent = agent(&pool).await;
    let parent = goal(&pool, agent, None, "ACTIVE", Some(600)).await;
    let direct = goal(&pool, agent, Some(parent), "PAUSED", None).await;
    let _grandchild = goal(&pool, agent, Some(direct), "ACTIVE", None).await;
    let archived = goal(&pool, agent, Some(parent), "ACTIVE", None).await;
    sqlx::query("UPDATE public.goals SET deleted_at=now() WHERE id=$1")
        .bind(archived)
        .execute(&pool)
        .await
        .unwrap();
    let (other_work, previous) = cycle(&pool, agent, parent, "TEMPORAL", 1).await;
    sqlx::query("UPDATE public.goal_cycles SET status='DECIDED',verdict='STOP',reason='Historic decision' WHERE id=$1")
        .bind(previous).execute(&pool).await.unwrap();
    let previous_snapshot = state(&pool, previous).await;
    let (work, cycle) = cycle(&pool, agent, parent, "TEMPORAL", 2).await;
    let before = state(&pool, cycle).await;
    let finished = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
    sqlx::query("UPDATE public.work SET lease_token=gen_random_uuid() WHERE id=$1")
        .bind(work).execute(&pool).await.unwrap();
    assert_eq!(close_cycle_after_forced_work(&pool, work, 1, finished).await.unwrap(), None);
    // The Work follow-up arrives late after the same Work acquired a newer
    // terminal revision. Its old receipt no longer describes the result.
    sqlx::query("UPDATE public.work SET revision=2,lease_token=NULL WHERE id=$1")
        .bind(work).execute(&pool).await.unwrap();
    assert_eq!(close_cycle_after_forced_work(&pool, work, 1, finished).await.unwrap(), None);
    assert_eq!(close_cycle_after_forced_work(&pool, other_work, 1, finished).await.unwrap(), None);
    assert_eq!(state(&pool, cycle).await, before);

    // Simulate a conflicting child-receipt writer. It allows the closure to
    // acquire Goal → cycle → Work and blocks only the final enqueue.
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO public.goal_cycle_triggers (id,goal_id,source_cycle_id) VALUES ($1,$2,$3)",
    )
    .bind(Uuid::new_v4())
    .bind(direct)
    .bind(cycle)
    .execute(&mut *blocker)
    .await
    .unwrap();
    let blocking_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let followup_pool = pool.clone();
    let followup = tokio::spawn(async move {
        close_cycle_after_forced_work(&followup_pool, work, 2, finished).await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_stat_activity
                 WHERE query LIKE 'INSERT INTO public.goal_cycle_triggers%'
                   AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocking_pid)
            .fetch_one(&pool)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("follow-up reached the locked child receipt");
    followup.abort();
    assert!(followup.await.unwrap_err().is_cancelled());
    blocker.rollback().await.unwrap();
    assert_eq!(state(&pool, cycle).await, before);
    let work_revision: i32 = sqlx::query_scalar("SELECT revision FROM public.work WHERE id=$1")
        .bind(work).fetch_one(&pool).await.unwrap();
    assert_eq!(work_revision, 2);

    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    let (left, right) = tokio::join!(
        close_cycle_after_forced_work(&pool, work, 2, finished),
        close_cycle_after_forced_work(&pool, work, 2, finished)
    );
    assert_eq!([left.unwrap(), right.unwrap()].into_iter().flatten().collect::<Vec<_>>(), vec![parent]);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let notice = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == "goal.update" && event["data"]["id"] == json!(parent) {
                assert_eq!(event["data"], json!({"id":parent}));
                break;
            }
        }
    }).await.expect("a committed forced cycle must refresh the Goal");
    let closed = state(&pool, cycle).await;
    assert_eq!(closed["verdict"], "CONTINUE");
    assert_eq!(closed["status"], "DECIDED");
    assert_eq!(closed["work_cost"], 1.25);
    assert_eq!(closed["progress_changed"], false);
    assert_eq!(closed["evidence"], json!([]));
    for key in ["lease_token", "lease_owner", "lease_expires_at", "continuation_context", "error"] {
        assert!(closed[key].is_null(), "{key}");
    }
    let next: DateTime<Utc> = sqlx::query_scalar("SELECT next_cycle_at FROM public.goals WHERE id=$1")
        .bind(parent).fetch_one(&pool).await.unwrap();
    assert_eq!(next, finished + TimeDelta::seconds(600));
    let recipients: Vec<Uuid> = sqlx::query_scalar(
        "SELECT goal_id FROM public.goal_cycle_triggers WHERE source_cycle_id=$1",
    )
    .bind(cycle)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(recipients, vec![direct]);
    let retained: (String, Value) = sqlx::query_as("SELECT feedback, data FROM public.work WHERE id=$1")
        .bind(work).fetch_one(&pool).await.unwrap();
    assert_eq!(retained.0, "Synthetic protected outcome");
    assert_eq!(retained.1, json!({"retention_reasons":["other_scope"],"receipt":"preserve"}));
    assert_eq!(state(&pool, previous).await, previous_snapshot);
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_force_stop_keeps_pause_and_completed_goal_authority() {
    let pool = pool().await;
    let agent = agent(&pool).await;
    let finished = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
    let epoch = finished - TimeDelta::days(1);
    let parent = goal(&pool, agent, None, "ACTIVE", Some(0)).await;
    for (status, pause, completed, kind, expected) in [
        ("PAUSED", Some("MANUAL"), None, "RELATIONAL", "CONTINUE"),
        ("COMPLETED", None, Some(epoch), "TEMPORAL", "STOP"),
        ("ERROR", Some("RUNTIME"), None, "TEMPORAL", "CONTINUE"),
    ] {
        let id = goal(&pool, agent, Some(parent), status, None).await;
        sqlx::query(
            "UPDATE public.goals SET pause_reason=$2, completed_at=$3, next_cycle_at=$4 WHERE id=$1",
        )
        .bind(id).bind(pause).bind(completed).bind(epoch)
        .execute(&pool).await.unwrap();
        let (work, cycle) = cycle(&pool, agent, id, kind, 1).await;
        assert_eq!(close_cycle_after_forced_work(&pool, work, 1, finished).await.unwrap(), Some(id));
        assert_eq!(state(&pool, cycle).await["verdict"], expected);
        type GoalState = (String, Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
        let actual: GoalState = sqlx::query_as(
            "SELECT status::text,pause_reason,completed_at,next_cycle_at FROM public.goals WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        if status == "ERROR" {
            assert_eq!(actual, ("ACTIVE".into(), None, None, None));
        } else {
            assert_eq!(actual, (status.into(), pause.map(String::from), completed, Some(epoch)));
        }
    }
}
