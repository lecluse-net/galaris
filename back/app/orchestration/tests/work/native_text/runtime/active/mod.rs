use super::*;

#[tokio::test]
async fn unrelated_scans_leave_live_owners_asleep_but_replacements_and_renewals_run() {
    let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let candidate = || Candidate {
        id: Uuid::new_v4(),
        external: false,
        expired: false,
        retired: false,
        plan: false,
        lease: Uuid::new_v4(),
        attempt: Uuid::new_v4(),
        inference: Some(Uuid::new_v4()),
        revision: 1,
        urgent: false,
    };
    let mut a = candidate();
    let b = candidate();
    let mut active = Active::default();
    assert!(active.ready(&pool, &a));
    assert!(active.ready(&pool, &b));
    assert!(!active.ready(&pool, &a));
    assert!(!active.ready(&pool, &b));
    active.needs_slot(a.id);
    assert!(!active.ready(&pool, &a));
    active.slot_available();
    assert!(active.ready(&pool, &a));
    assert!(!active.ready(&pool, &b));
    let crate::core::websocket::Wakeup::Observer(observe, _) =
        crate::app::work::control_wakeup()
    else {
        unreachable!()
    };
    observe(
        &pool,
        Some(("task.update", &serde_json::json!({"id": a.id}))),
    );
    assert!(active.changed().now_or_never().is_some());
    assert!(active.ready(&pool, &a));
    assert!(!active.ready(&pool, &b));
    a.lease = Uuid::new_v4();
    assert!(active.ready(&pool, &a));
    a.inference = Some(Uuid::new_v4());
    assert!(active.ready(&pool, &a));
    a.revision += 1;
    assert!(active.ready(&pool, &a));
    assert!(!active.ready(&pool, &a));
    a.urgent = true;
    assert!(active.ready(&pool, &a));
    active.retain(&[]);
    assert!(active.0.is_empty());
    assert!(active.ready(&pool, &b));
}
