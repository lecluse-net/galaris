#[cfg(test)]
#[tokio::test]
async fn stalled_cleanup_leaves_other_sessions_free_and_is_not_scheduled_twice() {
    let mut closures = Closures::default();
    let stalled = Uuid::new_v4();
    closures.schedule(stalled, std::future::pending());
    closures.schedule(stalled, async { panic!("duplicate cleanup") });
    closures.schedule(Uuid::new_v4(), async {});
    assert_eq!(closures.tasks.len(), 2);
    closures.tasks.join_next().await.unwrap().unwrap();
    closures.reap();
    assert_eq!(closures.active.len(), 1);
    assert!(closures.active.contains_key(&stalled));
}
