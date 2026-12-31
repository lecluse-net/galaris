#[test]
fn committed_notices_wake_only_the_selected_run_and_release_the_last_waiter() {
    let run = Uuid::new_v4();
    let first = Changes::new(run);
    let mut second = Changes::new(run);
    let unrelated = Changes::new(Uuid::new_v4());
    let Wakeup::Channel(_, notify) = result_wakeup() else { unreachable!() };
    notify(Some("lease"));
    assert!(!first.receiver.as_ref().unwrap().has_changed().unwrap());
    notify(Some(&run.to_string()));
    notify(Some(&run.to_string()));
    assert!(first.receiver.as_ref().unwrap().has_changed().unwrap());
    assert!(second.receiver.as_ref().unwrap().has_changed().unwrap());
    assert!(!unrelated.receiver.as_ref().unwrap().has_changed().unwrap());
    drop(first);
    assert!(WAITING.lock().unwrap().contains_key(&run));
    // A burst needs one recheck. Losing the listener invalidates all
    // cursors even when the last run-specific notice was already consumed.
    second.receiver.as_mut().unwrap().borrow_and_update();
    assert!(!second.receiver.as_ref().unwrap().has_changed().unwrap());
    notify(None);
    assert!(second.receiver.as_ref().unwrap().has_changed().unwrap());
    assert!(unrelated.receiver.as_ref().unwrap().has_changed().unwrap());
    drop(second);
    assert!(!WAITING.lock().unwrap().contains_key(&run));
}
