#[tokio::test]
async fn document_notices_coalesce_bursts_without_cross_pool_or_reconnect_scans() {
    use futures_util::FutureExt;

    let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let other = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let Wakeup::Observer(observe, connected) = document_wakeup() else {
        unreachable!()
    };
    let id = Uuid::new_v4();
    let notice = json!({"id":id});
    connected(&pool, true);
    observe(&pool, None);
    observe(&pool, Some(("memory.update", &notice)));
    observe(&pool, Some(("document.update", &json!({"id":"invalid"}))));
    observe(&other, Some(("document.create", &notice)));
    assert!(READY.notified().now_or_never().is_none());
    assert!(take_batch(&pool).is_empty());

    observe(&pool, Some(("document.create", &notice)));
    observe(&pool, Some(("document.update", &notice)));
    assert!(READY.notified().now_or_never().is_some());
    connected(&pool, false);
    connected(&pool, true);
    observe(&pool, None);
    assert!(READY.notified().now_or_never().is_none());
    assert!(take_batch(&other).is_empty());
    assert_eq!(take_batch(&pool), [id]);

    // A second commit during the first read requires another current-source read.
    observe(&pool, Some(("document.update", &notice)));
    assert!(READY.notified().now_or_never().is_some());
    assert_eq!(take_batch(&pool), [id]);
    let burst: Vec<_> = (0..=PENDING).map(|i| Uuid::from_u128(i as u128)).collect();
    for id in &burst {
        observe(&pool, Some(("document.update", &json!({"id":id}))));
    }
    assert!(READY.notified().now_or_never().is_some());
    for expected in burst[..PENDING].chunks(BATCH) {
        assert_eq!(take_batch(&pool), expected);
    }
    assert!(take_batch(&pool).is_empty());
}
