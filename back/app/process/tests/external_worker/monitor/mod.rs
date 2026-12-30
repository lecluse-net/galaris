use super::*;
use crate::app::process::external_callback::tests::leased_wait;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(in crate::app::process) async fn verify_unrelated(state: &AppState, id: Uuid) {
    let version: String = sqlx::query_scalar(
        "UPDATE public.process_runs SET
           launch_snapshot=launch_snapshot||jsonb_build_object('external_dispatch_runtime','rust'),
           updated_at='epoch' WHERE id=$1 RETURNING xmin::text"
    ).bind(id).fetch_one(&state.pool).await.unwrap();
    poll(state, id, version).await.unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT status='unknown' AND output->>'answer'='42' AND raw_snapshot->>'opaque'='true'
           AND engine_metadata->>'last_refresh_error_code'='invalid_response'
           AND NOT EXISTS (SELECT FROM public.process_run_events
               WHERE run_id=$1 AND event_type='engine.refresh')
         FROM public.process_runs WHERE id=$1"
    ).bind(id).fetch_one(&state.pool).await.unwrap());
}

pub(in crate::app::process) async fn verify(state: &AppState, id: Uuid, calls: &AtomicUsize) {
    let pool = &state.pool;
    let child = leased_wait(pool, id).await.unwrap();
    // The integration database can also contain other tests' running
    // executions. Never send their references to this test's provider.
    let candidate = |stale| async move {
        discover(pool, stale)
            .await
            .unwrap()
            .polls
            .into_iter()
            .find_map(|(run, version)| (run == id).then_some(version))
    };
    assert!(candidate(0).await.is_none(), "skip unmarked runs");
    sqlx::query(
        "UPDATE public.process_runs SET
        launch_snapshot=launch_snapshot||jsonb_build_object('external_dispatch_runtime','rust'),
        engine_metadata=jsonb_build_object('next_refresh_at',now()+interval '1 day')
        WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    assert!(candidate(0).await.is_none(), "respect backoff");
    sqlx::query(
        "UPDATE public.process_runs SET
        engine_metadata=jsonb_build_object('next_refresh_at','broken'),status='unknown',
        updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    assert!(candidate(3600).await.is_none(), "skip fresh runs");
    sqlx::query("UPDATE public.process_runs SET updated_at='epoch' WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    let superseded = candidate(0).await.unwrap();
    sqlx::query("UPDATE public.process_runs SET status='running' WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    poll(state, id, superseded).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "skip superseded candidate");
    let version = candidate(0).await.unwrap();
    assert!(
        poll(state, id, version).await.is_err(),
        "Work lease interrupts resolution"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='success' AND output->>'total'='42' AND await_resolved_at IS NULL
         FROM public.process_runs WHERE id=$1"
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1")
        .bind(child)
        .execute(pool)
        .await
        .unwrap();
    for _ in 0..2 {
        recover(pool, discover(pool, 0).await.unwrap().waits).await;
        assert!(candidate(0).await.is_none());
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "never poll again after terminal commit"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.await_resolved_at IS NOT NULL AND c.status='SUCCESS' AND NOT c.paused
                AND NOT p.paused AND p.data->>'collab_rounds'='1'
                AND (SELECT count(*) FROM public.process_run_events
                     WHERE run_id=r.id AND event_type='engine.refresh')=1
         FROM public.process_runs r JOIN public.work c ON c.id=r.await_work_id
         JOIN public.work p ON p.id=c.parent_id WHERE r.id=$1"
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    );
}
