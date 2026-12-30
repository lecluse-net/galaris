use super::*;

#[tokio::test]
async fn standby_and_drain_exclude_admissions_until_the_last_receipt() {
    use futures_util::FutureExt;
    let gate = Gate::default();
    assert!(gate.enter().is_none());
    let restart = gate.admitted();
    tokio::pin!(restart);
    assert!(restart.as_mut().now_or_never().is_none());
    gate.activated.cancel();
    let first = restart.await;
    let second = gate.enter().unwrap();
    gate.set_draining(true);
    drop(first);
    assert!(gate.enter().is_none());
    assert_eq!(gate.role(), "draining");
    let waiting = async { tokio::join!(gate.admitted(), gate.admitted()) };
    tokio::pin!(waiting);
    assert!(waiting.as_mut().now_or_never().is_none());
    drop(second);
    assert_eq!(gate.role(), "drained");
    gate.set_draining(true);
    assert!(waiting.as_mut().now_or_never().is_none());
    gate.set_draining(false);
    let (first, second) = tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("all suspended queues resume on an aborted handover");
    assert_eq!(gate.role(), "active");
    drop((first, second));
    assert!(gate.enter().is_some());
}
