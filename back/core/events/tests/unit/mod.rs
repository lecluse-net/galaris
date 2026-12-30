use super::*;

const CREATED: &str = "file.created";
const RENAMED: &str = "file.renamed";

#[test]
fn subscriptions_are_local_and_receive_only_their_signal() {
    let events = Events::default();
    let other = Events::default();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let subscribe = || {
        let calls = calls.clone();
        events.on(CREATED, move |id: &u32| calls.lock().unwrap().push(*id))
    };
    let first = subscribe();
    let second = subscribe();
    other.emit(CREATED, &1_u32);
    events.emit(RENAMED, &2);
    events.emit(CREATED, &3);
    events.off(first);
    events.emit(CREATED, &4);
    events.off(second);
    events.emit(CREATED, &5);
    assert_eq!(*calls.lock().unwrap(), [3, 3, 4]);
}

#[test]
fn removing_another_subscriber_cannot_stop_propagation() {
    let events = Arc::new(Events::default());
    let owner = Arc::downgrade(&events);
    let next = Arc::new(Mutex::new(None));
    let pending = next.clone();
    let _first = events.on(CREATED, move |_: &()| {
        if let Some(subscription) = pending.lock().unwrap().take() {
            owner.upgrade().unwrap().off(subscription);
        }
    });
    let count = Arc::new(Mutex::new(0));
    let calls = count.clone();
    *next.lock().unwrap() = Some(events.on(CREATED, move |_| *calls.lock().unwrap() += 1));
    events.emit(CREATED, &());
    events.emit(CREATED, &());
    assert_eq!(*count.lock().unwrap(), 1);
}
