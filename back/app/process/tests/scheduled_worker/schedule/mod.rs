use super::*;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_process_imports_leave_room_for_other_runs_and_stop_on_cancel()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await?, "rust_test");
    let (owner, _, agent, process) =
        crate::app::process::run_router::tests::operation_fixture(&pool).await;
    let ids: Vec<_> = (0..=PAGE).map(|_| Uuid::new_v4()).collect();
    let imports = &ids[..PAGE];
    let other = ids[PAGE];
    sqlx::query(
        "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,
            engine_code,correlation_id,callback_token,launch_snapshot,status,input,data,engine_metadata,updated_at)
         SELECT id,$2,$3,$4,'galaris',id::text,'synthetic',
            CASE WHEN id=$5 THEN $6::jsonb ELSE $7::jsonb END,'running','{}','{}',$8,
            CASE WHEN id=$5 THEN now() ELSE now()-interval '1 minute' END
         FROM unnest($1::uuid[]) AS r(id)",
    ).bind(&ids).bind(process).bind(agent).bind(owner).bind(other)
        .bind(json!({"http_dispatch_runtime":"rust"}))
        .bind(json!({"http_dispatch_runtime":"rust","native_import":true,"files":[{"uri":"synthetic"}]}))
        .bind(json!({"native":{"execution_profile":PROFILE}})).execute(&pool).await?;
    assert_eq!(Schedule::load(&pool, None, &[]).await?.len(), PAGE);
    assert_eq!(Schedule::load(&pool, None, imports).await?, [(other, 0.0)]);
    let mut hints = Changes { runs: ids.clone(), ..Changes::default() };
    assert_eq!(Schedule::load(&pool, Some(&hints), imports).await?, [(other, 0.0)]);
    hints.works.push(Uuid::new_v4());
    assert_eq!(Schedule::load(&pool, Some(&hints), imports).await?, [(other, 0.0)]);

    let mut loading = Loading::new();
    let mut reads = tokio::task::JoinSet::new();
    for &id in imports {
        let stop = CancellationToken::new();
        let read = reads.spawn(stop.clone().cancelled_owned());
        loading.insert(read.id(), Import { id, position: 0, stop });
    }
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(
        engine_metadata,'{native,cancel_requested}','true') WHERE id=$1")
        .bind(ids[0]).execute(&pool).await?;
    reconcile_imports(&pool, &loading, imports).await?;
    for job in loading.values() {
        assert_eq!(job.stop.is_cancelled(), job.id == ids[0]);
    }
    tokio::time::timeout(RETRY, reads.join_next()).await?.unwrap()?;
    Ok(())
}

#[test]
fn run_controls_are_coalesced_and_overflow_requests_recovery() {
    let first = Uuid::new_v4();
    let mut hints = Changes::default();
    for _ in 0..PAGE * 2 {
        hints.record(
            "process_run.update",
            &json!({"id":first, "status":"running"}),
        );
    }
    assert_eq!(hints.runs, vec![first]);
    assert!(!hints.scan);
    hints.record(
        "process_run.update",
        &json!({"id":first, "status":"cancelled"}),
    );
    assert!(hints.runs.is_empty());
    assert_eq!(hints.retired, vec![first]);
    for _ in 0..PAGE + 1 {
        hints.record("task.update", &json!({"id":Uuid::new_v4()}));
    }
    assert!(hints.scan);
    assert_eq!(hints.works.len(), PAGE);
    let mut hints = Changes::default();
    hints.record("process.wake", &Value::Null);
    assert!(hints.scan);
}

#[test]
fn updates_at_capacity_replace_existing_timers_without_evicting_peers() {
    let mut schedule = Schedule::new();
    for _ in 0..PAGE {
        schedule.committed(Uuid::new_v4(), Next::After(Duration::from_secs(60)));
    }
    let mut hints = Changes::default();
    for (id, _) in schedule.slots.iter().take(20) {
        hints.record("process_run.update", &json!({"id":id, "status":"queued"}));
    }
    let known: Vec<_> = hints.runs.iter().map(|id| (*id, 12.0)).collect();
    assert!(schedule.replacement_fits(&hints, &known));
    let work = Changes {
        works: vec![Uuid::new_v4()],
        ..Changes::default()
    };
    assert!(schedule.replacement_fits(&work, &[]));
    assert!(schedule.replacement_fits(&work, &known[..1]));
    assert!(!schedule.replacement_fits(&work, &[(Uuid::new_v4(), 0.0)]));
}

#[test]
fn ready_runs_rotate_around_parked_timers_and_release_after_commit() {
    let [first, second, slow] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let mut schedule = Schedule::new();
    schedule.reconcile += RECOVER;
    schedule.committed(slow, Next::After(Duration::from_secs(30)));
    schedule.committed(first, Next::Ready);
    schedule.committed(second, Next::Ready);
    assert_eq!(schedule.pop_ready(), Some(first));
    schedule.committed(first, Next::Ready);
    assert_eq!(schedule.pop_ready(), Some(second));
    schedule.committed(second, Next::Release);
    assert_eq!(schedule.pop_ready(), Some(first));
    schedule.committed(first, Next::Release);
    assert_eq!(schedule.pop_ready(), None);
    assert_eq!(schedule.slots.len(), 1);
    assert!(schedule.next_tick() <= Duration::from_secs(30));
}
