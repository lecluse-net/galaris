use super::*;

#[cfg(galaris_server)]
#[tokio::test]
async fn only_watched_work_and_listener_recovery_wake_the_batch() {
    let pool = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
    let peer = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
    let work = Uuid::new_v4();
    let owner = (work, Uuid::new_v4(), 17, 4);
    let mut controls = Controls::default();
    controls.subscribe(&pool, &[owner]);
    let crate::core::websocket::Wakeup::Observer(observe, _) = crate::browser_control_wakeup() else {
        unreachable!()
    };
    let event = json!({"id":work});
    observe(&pool, Some(("task.update", &json!({"id":Uuid::new_v4()}))));
    observe(&peer, Some(("task.update", &event)));
    assert!(controls.changed().now_or_never().is_none());
    for notice in [
        "task.update",
        "task.wake",
        "work_control.wake",
        "task.delete",
    ] {
        observe(&pool, Some((notice, &event)));
        observe(&pool, Some((notice, &event)));
        assert_eq!(controls.changed().now_or_never(), Some(Some(())));
        assert!(controls.changed().now_or_never().is_none());
    }
    controls.subscribe(&pool, &[(Uuid::new_v4(), owner.1, 17, 4)]);
    observe(&pool, Some(("task.update", &event)));
    assert!(controls.changed().now_or_never().is_none());
    observe(&pool, None);
    assert_eq!(controls.changed().now_or_never(), Some(Some(())));
}

#[tokio::test]
async fn releasing_one_tab_and_closing_a_pool_retire_only_their_own_slots() {
    let first = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
    let second = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
    let owner = (Uuid::new_v4(), Uuid::new_v4(), 17, 4);
    let tab = Uuid::new_v4();
    let sibling = Uuid::new_v4();
    let count = |pool: &PgPool| {
        let source = Arc::downgrade(&pool.connect_options());
        POOLS
            .lock()
            .unwrap()
            .iter()
            .find(|m| m.source.ptr_eq(&source))
            .map(|m| m.sessions.len())
    };
    track(&first, owner, tab, 60);
    track(&first, owner, sibling, 60);
    track(&second, owner, tab, 60);
    // A pending cleanup from another pool must not consume browser capacity.
    for id in 1..=2049 {
        track(&first, owner, Uuid::from_u128(id), 60);
    }
    assert_eq!(count(&first), Some(2051));
    for id in 1..=2049 {
        release(&first, owner, Uuid::from_u128(id));
    }
    release(&first, owner, tab);
    assert_eq!(count(&first), Some(1));
    assert_eq!(count(&second), Some(1));
    first.close().await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while count(&first).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(count(&second), Some(1));
    second.close().await;
}

#[test]
fn ownership_checks_coalesce_tabs_and_ignore_a_late_result_after_activity() {
    let mut monitor = Monitor {
        generation: Uuid::new_v4(),
        source: Weak::new(),
        sessions: BTreeMap::new(),
    };
    let work = Uuid::new_v4();
    let owner = (work, Uuid::new_v4(), 17, 4);
    let other_run = (work, Uuid::new_v4(), 17, 4);
    let snapshot = Instant::now();
    let live = |touched| Session {
        touched,
        expires: touched + Duration::from_secs(30),
    };
    let before = snapshot - Duration::from_secs(1);
    let first = (owner, Uuid::new_v4());
    let second = (owner, Uuid::new_v4());
    monitor.sessions.insert(first, live(before));
    monitor.sessions.insert(second, live(before));
    monitor
        .sessions
        .insert((other_run, Uuid::new_v4()), live(before));
    assert_eq!(monitor.owners(snapshot).len(), 2);
    monitor.sessions.insert(first, live(snapshot));
    assert_eq!(monitor.deadline(), Some(before + Duration::from_secs(30)));
    assert!(monitor.retire([owner].into(), snapshot).is_empty());
    assert_eq!(monitor.sessions.len(), 3);
    let later = snapshot + Duration::from_secs(1);
    let retired = monitor.retire([owner].into(), later);
    assert_eq!(retired.len(), 1);
    assert!(retired.contains(&owner));
    assert_eq!(monitor.owners(later), [other_run]);
    assert!(
        monitor
            .owners(snapshot + Duration::from_secs(31))
            .is_empty()
    );
    assert_eq!(monitor.deadline(), None);
}
