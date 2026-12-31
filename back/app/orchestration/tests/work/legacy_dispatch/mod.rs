use super::*;
use sqlx::Acquire;

/// Run inside the existing native Work HTTP fixture with its real model
/// profile and rights. Roll back before its provider workers start.
pub(in crate::app::orchestration::work) async fn verify(
    pool: &PgPool,
    user: i32,
    role: i32,
    agent: i32,
    key: &Encryption,
) {
    for dispatched in [false, true] {
        let id = Uuid::new_v4();
        let objective = "<p>Count the synthetic petals.</p>";
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO public.work
             (id,label,agent_id,requester_user_id,created_by,updated_by,ai,cost,objective,objective_media_type,
             forced_route,forced_effort,data,lifecycle_timing,status,paused,effort)
             VALUES ($1,'Handoff',$2,$3,$3,$3,false,0,$4,'text/html',$5,$6,$7,$8,'CREATE',false,'standard')")
            .bind(id).bind(agent).bind(user).bind(objective)
            .bind(dispatched.then_some("EXEC")).bind(dispatched.then_some("standard"))
            .bind(json!({"language":"en","_original_demand":objective,"execution_scope":native_create::draft_scope(id,objective,1)}))
            .bind(json!({"state":"queue","phase":"CREATE"})).execute(&mut *tx).await.unwrap();
        initial::coexist::remember(&mut tx, id, user, Some(role), Some(key))
            .await
            .unwrap();
        let dispatch = json!({"success":true,"driver_code":"internal","decision_inference":null,
            "decision":{"route":"EXEC","effort":"standard","organization":"direct","clarification_questions":[]},
            "prompt":"","tools_used":[],"contact_infos":[],"messages":[],"cost":0});
        if dispatched {
            sqlx::query("UPDATE public.work SET status='DISPATCH',dispatch_result=$2,attempt_count=1 WHERE id=$1")
                .bind(id).bind(&dispatch).execute(&mut *tx).await.unwrap();
            sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
                VALUES(gen_random_uuid(),$1,1,'CREATE','SUCCESS','synthetic:41:abcdef01',gen_random_uuid(),now(),$2)")
                .bind(id).bind(json!({"base_cost":0.0,"priority":0})).execute(&mut *tx).await.unwrap();
            let mut once = tx.begin().await.unwrap();
            assert!(Box::pin(reserve(pool, &mut once, id, key)).await.unwrap());
            once.rollback().await.unwrap();
        }
        let message = "TimeoutError: Scheduler lease expired before the action completed.";
        let prior = Uuid::new_v4();
        let n = if dispatched { 2_i32 } else { 1 };
        sqlx::query(
            "UPDATE public.work SET attempt_count=$2,consecutive_failures=1,
            next_attempt_at=clock_timestamp(),last_error=$3 WHERE id=$1",
        )
        .bind(id)
        .bind(n)
        .bind(message)
        .execute(&mut *tx)
        .await
        .unwrap();
        let metadata = json!({"priority":1,"base_cost":0,"network_failure":false,
            "harness_failure":{"code":"timeout","retry":"reconcile","message":message,"effects":"possible"}});
        sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data,retryable,error)
            VALUES($1,$2,$3,$4,'RETRY','synthetic:41:abcdef01',gen_random_uuid(),now(),$5,true,$6)")
            .bind(prior).bind(id).bind(n).bind(if dispatched{"DISPATCH"}else{"CREATE"})
            .bind(&metadata).bind(message).execute(&mut *tx).await.unwrap();
        for sql in [
            // A receipt can arrive after the expired lease was requeued.
            // The new scheduler must still refuse to start another execution.
            "INSERT INTO public.service_work_mcp_receipts(id,work_id,agent_id,operation_uuid,tool_name)
             SELECT gen_random_uuid(),id,agent_id,gen_random_uuid(),'file_create'
             FROM public.work WHERE id=$1",
            "UPDATE public.work SET data=data-'native_initial' WHERE id=$1",
            "UPDATE public.work SET paused=true WHERE id=$1",
            "UPDATE public.work SET next_attempt_at=now()+interval '1 hour' WHERE id=$1",
            "UPDATE public.work SET dispatch_result=COALESCE(dispatch_result,'{}'::jsonb) ||
                 jsonb_build_object('tools_used',jsonb_build_array('synthetic')) WHERE id=$1",
            "UPDATE public.work SET data=data||jsonb_build_object('_agent_run_identity',1) WHERE id=$1",
            "UPDATE public.work_attempts SET data=data||jsonb_build_object('agent_checkpoint',1) WHERE work_id=$1",
        ] {
            let mut denied = tx.begin().await.unwrap();
            sqlx::query(sql)
                .bind(id)
                .execute(&mut *denied)
                .await
                .unwrap();
            assert!(!Box::pin(reserve(pool, &mut denied, id, key)).await.unwrap());
            denied.rollback().await.unwrap();
        }
        let mut denied = tx.begin().await.unwrap();
        sqlx::query("DELETE FROM public.assignments WHERE user_id=$1 AND role_id=$2")
            .bind(user)
            .bind(role)
            .execute(&mut *denied)
            .await
            .unwrap();
        assert!(matches!(
            Box::pin(reserve(pool, &mut denied, id, key)).await,
            Err(LaunchError::Forbidden)
        ));
        denied.rollback().await.unwrap();
        assert!(Box::pin(reserve(pool, &mut tx, id, key)).await.unwrap());
        assert!(!Box::pin(reserve(pool, &mut tx, id, key)).await.unwrap());
        let intact:bool=sqlx::query_scalar("SELECT EXISTS (
            SELECT FROM public.work w
            JOIN public.work_attempts p ON p.work_id=w.id AND p.attempt_number=$2
            JOIN public.work_attempts d ON d.work_id=w.id AND d.attempt_number=$2+1
            JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=$2+2
            JOIN public.llm_inferences i ON to_jsonb(i.id)=a.data#>'{agent_run,execution_inference_id}'
            WHERE w.id=$1 AND w.status='EXEC' AND w.attempt_count=$2+2 AND p.id=$3 AND p.data=$4
              AND p.status='RETRY' AND d.status='SUCCESS' AND a.status='CLAIMED'
              AND d.data#>'{native_legacy_dispatch,previous}'=to_jsonb(p.id)
              AND d.data#>'{native_legacy_dispatch,dispatch}'=$5
              AND w.lease_token=a.lease_token AND w.lease_owner=a.worker_id
              AND NOT (w.data ?| ARRAY['native_initial','native_legacy_dispatch']))")
            .bind(id).bind(n).bind(prior).bind(&metadata).bind(if dispatched{dispatch}else{Value::Null})
            .fetch_one(&mut *tx).await.unwrap();
        assert!(intact);
        tx.rollback().await.unwrap();
    }
}
