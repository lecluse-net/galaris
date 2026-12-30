#[test]
fn disk_reserve_tracks_pending_writes_and_scales_to_small_volumes() {
    assert!(fits(1000, 100, 25, 25));
    assert!(!fits(1000, 100, 25, 26));
    assert!(fits(u64::MAX, DISK_RESERVE * 3, 0, DISK_RESERVE * 2));
    assert!(!fits(u64::MAX, u64::MAX, 1, u64::MAX));
}
