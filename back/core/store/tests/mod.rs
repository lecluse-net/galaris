use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{
    sync::Notify,
    time::{Duration, timeout},
};

static LABELS: Store<i32, String> = Store::new(&["labels"], 2, 16, |_, value| {
    size_of::<i32>() + value.capacity()
});

#[tokio::test]
async fn coalesce_misses_reject_late_results_and_release_on_disconnect() {
    // No listener is attached to these lazy pools. Exercise the observer's
    // connection and commit boundaries without running a PostgreSQL server.
    let pool = PgPool::connect_lazy("postgres://unused@localhost/synthetic").unwrap();
    let other = PgPool::connect_lazy("postgres://unused@localhost/synthetic").unwrap();
    let Wakeup::Observer(observe, connected) = wakeup() else {
        unreachable!()
    };
    let loads = AtomicUsize::new(0);
    let load = || async {
        let n = loads.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        Ok::<_, ()>(n.to_string())
    };
    let read = |key| LABELS.get_or_try_init(&pool, key, load);
    connected(&pool, true);
    assert_eq!(loads.load(Ordering::SeqCst), 0);
    let results = futures_util::future::join_all((0..32).map(|_| read(1))).await;
    let first = results.first().unwrap().as_ref().unwrap();
    assert!(
        results
            .iter()
            .all(|row| Arc::ptr_eq(first, row.as_ref().unwrap()))
    );
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    observe(
        &pool,
        Some((crate::core::websocket::REFERENCE_INVALIDATE, &serde_json::json!(["unrelated"]))),
    );
    invalidate(&other, &[]);
    connected(&other, false);
    assert_eq!(*read(1).await.unwrap(), "0");
    assert_eq!(*LABELS.get_or_try_init(&other, 1, load).await.unwrap(), "1");
    assert_eq!(*read(1).await.unwrap(), "0");

    // A slow read does not block another key or repopulate after invalidation.
    let started = Notify::new();
    let resume = Notify::new();
    let count = AtomicUsize::new(0);
    let slow = LABELS.get_or_try_init(&pool, 2, || async {
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            started.notify_one();
            resume.notified().await;
            Ok::<_, ()>("obsolete".into())
        } else {
            Ok("current".into())
        }
    });
    let race = async {
        tokio::join!(slow, async {
            started.notified().await;
            assert_eq!(*read(3).await.unwrap(), "2");
            invalidate(&pool, &["labels"]);
            resume.notify_one();
        })
    };
    let (result, _) = timeout(Duration::from_secs(2), race).await.unwrap();
    assert_eq!(*result.unwrap(), "current");
    assert_eq!(*read(2).await.unwrap(), "current");
    assert_eq!(count.load(Ordering::SeqCst), 2);

    // Check failures, oversized values and absences at the public boundary.
    assert!(
        LABELS
            .get_optional(&pool, 4, || async { Ok::<_, ()>(None) })
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        LABELS
            .get_or_try_init(&pool, 4, || async { Err(()) })
            .await
            .is_err()
    );
    // Both readers have subscribed when the first load is rejected. Each
    // must receive only its own result, even during a simultaneous miss.
    let large = |tag: &'static str| {
        LABELS.get_or_try_init(&pool, 4, move || async move {
            tokio::task::yield_now().await;
            Ok::<_, ()>(tag.repeat(32))
        })
    };
    let (a, b) = tokio::join!(large("a"), large("b"));
    assert_eq!(*a.unwrap(), "a".repeat(32));
    assert_eq!(*b.unwrap(), "b".repeat(32));
    assert_eq!(*read(4).await.unwrap(), "3");
    assert_eq!(*read(5).await.unwrap(), "4");
    assert_eq!(*read(2).await.unwrap(), "5"); // oldest idle entry evicted
    connected(&pool, false);
    assert_eq!(*read(2).await.unwrap(), "6");
    assert_eq!(*read(2).await.unwrap(), "7");
    connected(&pool, true);
    assert_eq!(*read(2).await.unwrap(), "8");

    let stalled = LABELS.get_or_try_init(&pool, 1, std::future::pending::<Result<String, ()>>);
    assert!(timeout(Duration::from_millis(10), stalled).await.is_err());
    assert_eq!(*read(1).await.unwrap(), "9");
    observe(
        &pool,
        Some((crate::core::websocket::REFERENCE_INVALIDATE, &serde_json::json!(["labels"]))),
    );
    assert_eq!(*read(1).await.unwrap(), "10");

    static REFERENCES: Store<i32, String> = Store::reference_keys(&["agents"]);
    let catalogue = |id| REFERENCES.get_or_try_init(&pool, id, load);
    let original = catalogue(1).await.unwrap();
    for id in 2..=150 {
        catalogue(id).await.unwrap();
    }
    assert!(Arc::ptr_eq(&original, &catalogue(1).await.unwrap()));
    invalidate(&pool, &["agents"]);
    assert!(!Arc::ptr_eq(&original, &catalogue(1).await.unwrap()));
    connected(&pool, false);
}
