use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

fn timing() -> Timing {
    Timing {
        signalling: Duration::from_secs(2),
        check_interval: Duration::from_millis(10),
        check_deadline: Duration::from_millis(200),
        stop_receipt: Duration::from_millis(30),
    }
}

struct TestPeer {
    offered: Notify,
    offer_ready: watch::Sender<bool>,
    candidate_seen: Notify,
    candidate_ready: watch::Sender<bool>,
    candidates: Mutex<Vec<Option<String>>>,
    remote_end: watch::Sender<bool>,
    closing: Notify,
    close_ready: watch::Sender<bool>,
    physically_closed: AtomicBool,
}

impl TestPeer {
    fn new(gathered: bool, can_close: bool) -> Arc<Self> {
        Arc::new(Self {
            offered: Notify::new(),
            offer_ready: watch::channel(gathered).0,
            candidate_seen: Notify::new(),
            candidate_ready: watch::channel(true).0,
            candidates: Mutex::new(Vec::new()),
            remote_end: watch::channel(false).0,
            closing: Notify::new(),
            close_ready: watch::channel(can_close).0,
            physically_closed: AtomicBool::new(false),
        })
    }
}

async fn ready(sender: &watch::Sender<bool>) {
    sender.subscribe().wait_for(|ready| *ready).await.unwrap();
}

impl Peer for Arc<TestPeer> {
    type Error = ();

    async fn negotiate(&self, _offer: Offer) -> Result<Answer, ()> {
        self.offered.notify_one();
        ready(&self.offer_ready).await;
        Ok(Answer {
            sdp: "local synthetic peer answer".into(),
        })
    }

    async fn add_candidate(&self, candidate: Candidate) -> Result<(), ()> {
        self.candidate_seen.notify_one();
        ready(&self.candidate_ready).await;
        self.candidates.lock().unwrap().push(candidate.value);
        Ok(())
    }

    async fn ended(&self) {
        ready(&self.remote_end).await;
    }

    async fn close(&self) {
        self.closing.notify_one();
        ready(&self.close_ready).await;
        self.physically_closed.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct Access {
    open: Arc<AtomicBool>,
    relay_proven: bool,
}

impl Access {
    fn granted() -> Self {
        Self {
            open: Arc::new(AtomicBool::new(true)),
            relay_proven: true,
        }
    }
    fn revoke(&self) {
        self.open.store(false, Ordering::SeqCst);
    }
}

impl Guard for Access {
    async fn allows(&self, _binding: &Binding) -> bool {
        self.open.load(Ordering::SeqCst)
    }
    fn admits_answer(&self, _answer: &Answer) -> bool {
        self.relay_proven
    }
}

fn binding(owner: i32) -> Binding {
    Binding::new(owner, 17, 26, "synthetic-room", "user:3").unwrap()
}

fn offer() -> Offer {
    Offer {
        sdp: "local synthetic peer offer".into(),
        language: "fr".into(),
    }
}

fn ice() -> Vec<Candidate> {
    vec![
        Candidate {
            value: Some("candidate:fixture".into()),
            mid: Some("audio".into()),
            line: Some(0),
        },
        Candidate {
            value: None,
            mid: None,
            line: None,
        },
    ]
}

async fn wait(signal: &Notify) {
    timeout(Duration::from_secs(1), signal.notified())
        .await
        .unwrap();
}

async fn idle(supervisor: &Supervisor, binding: &Binding) {
    timeout(Duration::from_secs(1), async {
        while supervisor
            .slots
            .lock()
            .unwrap()
            .contains_key(binding.canonical_room())
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn one_offer_per_room_and_no_stale_ice_or_stop_after_reconnection() {
    let supervisor = Supervisor::new(timing());
    let scope = binding(3);
    let peer = TestPeer::new(false, true);
    let start = tokio::spawn({
        let supervisor = supervisor.clone();
        let scope = scope.clone();
        let peer = peer.clone();
        async move {
            supervisor
                .start(scope, offer(), Access::granted(), || Ok(peer))
                .await
        }
    });
    wait(&peer.offered).await;
    assert!(supervisor.active(&scope).is_none());
    let duplicate = supervisor
        .start::<Arc<TestPeer>, _>(binding(4), offer(), Access::granted(), || {
            panic!("second peer")
        })
        .await;
    assert_eq!(duplicate.err(), Some(Rejection::Busy));
    peer.offer_ready.send_replace(true);
    let first = start.await.unwrap().unwrap().call;
    assert_eq!(supervisor.active(&scope), Some(first.clone()));
    assert_eq!(
        supervisor
            .candidates(&binding(4), &first.call_id, ice())
            .await,
        Err(Rejection::Gone)
    );
    supervisor
        .candidates(&scope, &first.call_id, ice())
        .await
        .unwrap();
    assert_eq!(
        *peer.candidates.lock().unwrap(),
        [Some("candidate:fixture".into()), None]
    );
    assert_eq!(supervisor.stop(&scope, &first.call_id).await, Stop::Closed);
    assert!(peer.physically_closed.load(Ordering::SeqCst));
    let second_peer = TestPeer::new(true, true);
    let second = supervisor
        .start(scope.clone(), offer(), Access::granted(), {
            let peer = second_peer.clone();
            || Ok(peer)
        })
        .await
        .unwrap()
        .call;
    assert_ne!(first.call_id, second.call_id);
    assert_eq!(
        supervisor.candidates(&scope, &first.call_id, ice()).await,
        Err(Rejection::Gone)
    );
    assert_eq!(
        supervisor.stop(&scope, &first.call_id).await,
        Stop::Inactive
    );
    assert_eq!(supervisor.active(&scope), Some(second.clone()));
    second_peer.remote_end.send_replace(true);
    idle(&supervisor, &scope).await;
    assert!(second_peer.physically_closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn permission_recheck_is_independent_of_stalled_ice_and_waits_for_physical_stop() {
    let supervisor = Supervisor::new(timing());
    let scope = binding(3);
    let peer = TestPeer::new(true, false);
    let access = Access::granted();
    let call = supervisor
        .start(scope.clone(), offer(), access.clone(), {
            let peer = peer.clone();
            || Ok(peer)
        })
        .await
        .unwrap()
        .call;
    peer.candidate_ready.send_replace(false);
    let ice_request = tokio::spawn({
        let supervisor = supervisor.clone();
        let scope = scope.clone();
        let id = call.call_id.clone();
        async move { supervisor.candidates(&scope, &id, ice()).await }
    });
    wait(&peer.candidate_seen).await;
    access.revoke();
    wait(&peer.closing).await;
    assert_eq!(ice_request.await.unwrap(), Err(Rejection::Gone));
    assert!(peer.candidates.lock().unwrap().is_empty());
    assert_eq!(
        supervisor.stop(&scope, &call.call_id).await,
        Stop::Unconfirmed
    );
    assert!(!peer.physically_closed.load(Ordering::SeqCst));
    assert_eq!(supervisor.active(&scope), Some(call.clone()));
    let busy = supervisor
        .start::<Arc<TestPeer>, _>(scope.clone(), offer(), Access::granted(), || {
            panic!("peer still open")
        })
        .await;
    assert_eq!(busy.err(), Some(Rejection::Busy));
    peer.close_ready.send_replace(true);
    let closed = supervisor.stop(&scope, &call.call_id).await;
    assert!(matches!(closed, Stop::Closed | Stop::Inactive));
    assert!(peer.physically_closed.load(Ordering::SeqCst));
    assert!(supervisor.active(&scope).is_none());
}

#[tokio::test]
async fn a_denied_answer_or_cancelled_offer_never_publishes_an_active_call() {
    let supervisor = Supervisor::new(timing());
    let scope = binding(3);
    for (abort, error) in [(true, None), (false, Some(Rejection::Denied))] {
        let peer = TestPeer::new(false, false);
        let access = Access::granted();
        let request = tokio::spawn({
            let supervisor = supervisor.clone();
            let scope = scope.clone();
            let access = access.clone();
            let peer = peer.clone();
            async move { supervisor.start(scope, offer(), access, || Ok(peer)).await }
        });
        wait(&peer.offered).await;
        if abort {
            request.abort();
        } else {
            access.revoke();
            peer.offer_ready.send_replace(true);
        }
        wait(&peer.closing).await;
        if abort {
            assert!(request.await.err().unwrap().is_cancelled());
        } else {
            assert_eq!(request.await.unwrap().err(), error);
        }
        assert!(supervisor.active(&scope).is_none());
        let busy = supervisor
            .start::<Arc<TestPeer>, _>(scope.clone(), offer(), Access::granted(), || {
                panic!("peer still open")
            })
            .await;
        assert_eq!(busy.err(), Some(Rejection::Busy));
        peer.close_ready.send_replace(true);
        idle(&supervisor, &scope).await;
        assert!(peer.physically_closed.load(Ordering::SeqCst));
    }
    let access = Access {
        relay_proven: false,
        ..Access::granted()
    };
    let rejected = supervisor
        .start(scope.clone(), offer(), access, || {
            Ok(TestPeer::new(true, true))
        })
        .await;
    assert_eq!(rejected.err(), Some(Rejection::MissingRelay));
    assert!(supervisor.active(&scope).is_none());
}
