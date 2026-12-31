use super::*;
use crate::core::{database, settings::Settings};

pub(in crate::app::orchestration::work::native_plan) async fn check_terminal_suffix_after_purge(
    tx: &mut Tx<'_>,
    root: Uuid,
    completed: Uuid,
    held: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.work SET status='ERROR',paused=false,revision=revision+1,
             last_error='Synthetic operator stop',feedback='Synthetic operator stop',
             data=data-'pause_reasons' WHERE id=$1",
    )
    .bind(root)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE public.work_attempts SET data=data||'{\"native_plan_workflow\":true}'::jsonb
         WHERE work_id=$1 AND phase='PLAN'",
    )
    .bind(root)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM public.work WHERE id=$1 AND status='SUCCESS'")
        .bind(completed)
        .execute(&mut **tx)
        .await?;
    let work = lock_root(tx, root)
        .await
        .expect("lock terminal root")
        .unwrap();
    let original = lock_original(tx, root).await.expect("archived publication");
    let evidence = original
        .publication_evidence(root)
        .expect("exact planning evidence");
    close_cancelled_suffix(tx, &work, &original, evidence)
        .await
        .expect("close exact held child without the purged completed sibling");
    let skipped = sqlx::query_scalar::<_, bool>(
        "SELECT status='ERROR' AND NOT paused AND attempt_count=0
                AND data->'plan_skipped'='true'::jsonb
                AND execution_result->>'result'='Synthetic operator stop'
         FROM public.work WHERE id=$1",
    )
    .bind(held)
    .fetch_one(&mut **tx)
    .await?;
    assert!(skipped);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_native_plan_closes_only_marked_cancelled_or_expired_attempts()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let mut tx = pool.begin().await?;
    let code = format!("plan-close-{}", Uuid::new_v4().simple());
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Agent') RETURNING id",
    )
    .bind(&code)
    .bind(user)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let mut work = Vec::new();
    for (enrolled, scheduler_status, cancelled) in [
        (true, "PLAN", false),
        (true, "ERROR", true),
        (false, "PLAN", false),
    ] {
        let id = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let lease = Uuid::new_v4();
        let identity = json!({
            "work_id":id,"attempt_id":attempt,"work_step":"planning",
            "request_run_id":Uuid::new_v4(),"planning_inference_id":Uuid::new_v4(),
        });
        let error = cancelled.then_some("Synthetic cancellation");
        sqlx::query(
            "INSERT INTO public.work
                (id,label,status,effort,ai,agent_id,requester_user_id,attempt_count,lease_owner,
                 lease_token,lease_expires_at,cost,cancel_requested,last_error,feedback,data)
             VALUES($1,'Synthetic plan',$2::workstatus,'high',false,$3,$4,1,$5,$6,
                    clock_timestamp()-interval '1 second',0.125,$7,$8,$8,$9)",
        )
        .bind(id)
        .bind(scheduler_status)
        .bind(agent)
        .bind(user)
        .bind(WORKER)
        .bind(lease)
        .bind(cancelled)
        .bind(error)
        .bind(json!({"_agent_run_identity":identity}))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.work_attempts
                (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
             VALUES($1,$2,1,'PLAN','CLAIMED',$3,$4,$5)",
        )
        .bind(attempt)
        .bind(id)
        .bind(WORKER)
        .bind(lease)
        .bind(json!({"agent_run":identity, "native_plan_workflow":enrolled}))
        .execute(&mut *tx)
        .await?;
        work.push((id, enrolled, cancelled));
    }
    // A restart can discover more unleased publications than the
    // scheduler's concurrency limit. Hold all of them like a budget
    // reader, including the final partial page.
    let parked = (0..=ROOTS_PER_PASS).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    sqlx::query(
        "WITH roots AS (
           INSERT INTO public.work
               (id,label,status,effort,ai,cost,agent_id,requester_user_id,attempt_count,
                lease_owner,paused,plan,data)
           SELECT id,'Synthetic parked plan','PLAN','high',false,0,$2,$3,1,$4,true,
                  jsonb_build_object('steps','[]'::jsonb,'cursor',0),$5::jsonb
           FROM unnest($1::uuid[]) AS id RETURNING id
         )
         INSERT INTO public.work_attempts
             (id,work_id,attempt_number,phase,status,worker_id,lease_token,data,finished_at)
         SELECT gen_random_uuid(),id,1,'PLAN','SUCCESS',$4,gen_random_uuid(),$6::jsonb,
                clock_timestamp() FROM roots",
    )
    .bind(&parked)
    .bind(agent)
    .bind(user)
    .bind(WORKER)
    .bind(json!({"pause_reasons":[HOLD]}))
    .bind(json!({"native_plan_workflow":true,"agent_run":{"work_step":"planning"}}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut left_cursor = PlanCursor::default();
    let mut right_cursor = PlanCursor::default();
    let mut reader = pool.begin().await?;
    sqlx::query("SELECT id FROM public.work WHERE id=$1 OR id=ANY($2) FOR SHARE")
        .bind(work[0].0)
        .bind(&parked)
        .execute(&mut *reader)
        .await?;
    let (retry, mut skipped) = reconcile_native_plans(
        &pool, &store, None, &[], &mut left_cursor,
    ).await.expect("contention schedules another pass");
    assert!(retry && skipped.contains(&work[0].0));
    assert!(parked.iter().any(|id| !skipped.contains(id)));
    let (retry, last) = reconcile_native_plans(
        &pool, &store, None, &[], &mut left_cursor,
    ).await.expect("resume the interrupted page");
    assert!(retry);
    skipped.extend(last);
    assert!(parked.iter().all(|id| skipped.contains(id)));
    sqlx::query("DELETE FROM public.work_attempts WHERE work_id=ANY($1)")
        .bind(&parked).execute(&mut *reader).await?;
    sqlx::query("DELETE FROM public.work WHERE id=ANY($1)")
        .bind(&parked).execute(&mut *reader).await?;
    reader.commit().await?;
    for _ in 0..2 {
        let (left, right) = tokio::join!(
            reconcile_native_plans(&pool, &store, None, &[], &mut left_cursor),
            reconcile_native_plans(&pool, &store, None, &[], &mut right_cursor),
        );
        left.expect("reconcile marked plans");
        right.expect("replay reconciliation");
    }
    for (id, enrolled, cancelled) in work {
        let (status, error, has_lease, cost, result, attempt, closed): (
            String,
            Option<String>,
            bool,
            f64,
            Option<Value>,
            String,
            bool,
        ) = sqlx::query_as(
            "SELECT t.status::text,t.last_error,t.lease_token IS NOT NULL,t.cost,
                        t.execution_result,a.status,a.finished_at IS NOT NULL
                 FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
                 WHERE t.id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cost, 0.125);
        assert_eq!(has_lease, !enrolled);
        assert_eq!(closed, enrolled);
        match (enrolled, cancelled) {
            (true, true) => {
                assert_eq!((status.as_str(), attempt.as_str()), ("ERROR", "CANCELLED"));
                assert_eq!(error.as_deref(), Some("Synthetic cancellation"));
                assert!(result.is_none());
            }
            (true, false) => {
                assert_eq!((status.as_str(), attempt.as_str()), ("ERROR", "ERROR"));
                assert_eq!(
                    error.as_deref(),
                    Some("The native Work planning lease expired.")
                );
                assert_eq!(result.expect("expired phase result")["success"], false);
            }
            (false, _) => {
                assert_eq!((status.as_str(), attempt.as_str()), ("PLAN", "CLAIMED"));
                assert!(error.is_none() && result.is_none());
            }
        }
    }
    Ok(())
}
