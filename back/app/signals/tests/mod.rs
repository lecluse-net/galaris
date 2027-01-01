use super::*;

#[tokio::test]
async fn clock_coalesces_bursts_without_delaying_the_next_notice() {
    let signal = Signal::new();
    let mut clock = signal.clock(Duration::from_secs(30));
    for _ in 0..2 {
        signal.wake();
        signal.wake();
        tokio::select! {
            biased;
            _ = clock.tick() => {}
            _ = std::future::ready(()) => panic!("a pending notice must wake the consumer"),
        }
        assert!(!clock.changes.has_changed().unwrap());
    }
    clock.not_before(Instant::now() + Duration::from_secs(30));
    signal.wake();
    tokio::select! {
        biased;
        _ = clock.tick() => panic!("honor the consumer's explicit deadline"),
        _ = std::future::ready(()) => {}
    }
    assert!(clock.changes.has_changed().unwrap());
}
