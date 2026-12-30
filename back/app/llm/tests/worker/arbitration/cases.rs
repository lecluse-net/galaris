#[tokio::test]
async fn committed_capacity_rotates_contenders_and_survives_a_listener_gap() {
    use futures_util::FutureExt;
    use tokio::time::timeout;

    let Wakeup::Channel(_, release) = capacity_wakeup() else { unreachable!() };
    let provider = i32::MAX - 1;
    let notice = provider.to_string();
    let first = Ticket::embedded(Some(1), Uuid::new_v4(), provider);
    let second = Ticket::embedded(Some(2), Uuid::new_v4(), provider);
    let other = Ticket::embedded(None, Uuid::new_v4(), provider - 1);
    let shared = Ticket::personal(3, 2, provider - 2, Some("openai-chatgpt"));

    assert!(first.try_turn());
    assert!(!second.try_turn());
    // The failed SQL admission overlaps a release on another server.
    release(Some(&notice));
    first.defer(true);
    assert!(first.wake().now_or_never().is_some());
    for ticket in [&first, &other, &shared] {
        assert!(ticket.try_turn());
        ticket.defer(true);
    }

    let short = Duration::from_millis(500);
    {
        let waiting = first.wake();
        tokio::pin!(waiting);
        assert!(waiting.as_mut().now_or_never().is_none());
        release(Some("invalid"));
        release(Some("0"));
        assert!(shared.try_turn());
        shared.defer(true);
        assert!(waiting.as_mut().now_or_never().is_none());
        release(Some(&notice));
        release(Some(&notice));
        timeout(short, waiting).await.unwrap();
        assert!(first.try_turn());
        assert!(!second.try_turn());
        assert!(!other.try_turn());
        assert!(!shared.try_turn());
        first.admitted();
    }
    // A local release during the next check has the same race as a remote one.
    assert!(second.try_turn());
    drop(first);
    second.defer(true);
    assert!(second.try_turn());
    second.defer(true);
    release(None);
    for ticket in [&second, &other, &shared] {
        timeout(short, ticket.wake()).await.unwrap();
        assert!(ticket.try_turn());
    }
    second.defer(false);
    release(Some(&notice));
    assert!(!second.try_turn(), "capacity cannot bypass a busy budget");
    drop(second);
    assert!(!QUEUES.lock().unwrap().contains_key(&Some(provider)));
}

#[tokio::test]
async fn cancelling_the_selected_contender_hands_off_without_waiting_for_a_release() {
    use futures_util::FutureExt;
    let first = Ticket::embedded(None, Uuid::new_v4(), i32::MAX);
    let second = Ticket::embedded(None, Uuid::new_v4(), i32::MAX);
    assert!(first.try_turn());
    let waiting = second.wake();
    tokio::pin!(waiting);
    assert!(waiting.as_mut().now_or_never().is_none());
    drop(first);
    tokio::time::timeout(Duration::from_millis(500), waiting).await.unwrap();
    assert!(second.try_turn());
}

#[test]
fn private_child_workers_inherit_their_owner_without_elevating_public_requests() {
    let round = Uuid::new_v4();
    let mut authority = InferenceAuthority {
        requester_user_id: Some(12),
        source_kind: Some(super::tools::process::SOURCE.into()),
        source_id: Some(round.to_string()),
        origin_claim: Some(serde_json::json!({"claim":{"round_id":round}})),
        ..Default::default()
    };
    let base = Context {
        user: Some(12),
        owner: round,
        mission: round,
        priority: 2,
    };
    let mut dialogue = base;
    assert_eq!(dialogue.standalone(&authority, None), None);
    assert_eq!((dialogue.priority, dialogue.owner), (1, round));
    authority.authenticated_direct = true;
    let mut direct = base;
    assert_eq!(direct.standalone(&authority, None), None);
    assert_eq!((direct.priority, direct.owner), (2, personal_owner(12)));
    let mut delegated = base;
    delegated.standalone(&authority, Some(12));
    assert_ne!(direct.owner, delegated.owner);
    authority.authenticated_direct = false;
    let work = Uuid::new_v4();
    authority.source_kind = Some(super::tools::summary::SOURCE.into());
    authority.source_id = Some(work.to_string());
    let mut summary = base;
    assert_eq!(summary.standalone(&authority, None), Some(work));
    assert_eq!(summary.priority, 2);
}

#[test]
fn provider_arbitration_respects_capacity_classes_and_rotates_sibling_work() {
    use std::time::Duration;
    let mut queue = Queue::default();
    let now = Instant::now();
    let first = Context {
        user: Some(12),
        mission: Uuid::new_v4(),
        owner: Uuid::new_v4(),
        priority: 2,
    };
    let sibling = Context {
        owner: Uuid::new_v4(),
        ..first
    };
    let independent = Context {
        mission: Uuid::new_v4(),
        owner: Uuid::new_v4(),
        ..first
    };
    let dialogue = Context {
        priority: 1,
        ..independent
    };
    for (id, context) in [
        (1, first),
        (2, first),
        (3, sibling),
        (4, independent),
        (5, dialogue),
    ] {
        queue.entries.insert(
            id,
            Entry {
                context,
                created: now,
                eligible: now,
                active: id == 1,
                notify: Arc::new(Notify::new()),
            },
        );
    }
    assert_eq!(queue.next(now), Some(5));
    queue.entries.remove(&5);
    assert_eq!(queue.next(now), Some(4));
    queue.entries.remove(&4);
    assert_eq!(queue.next(now), Some(3));
    queue.entries.remove(&1);
    assert_eq!(queue.next(now), Some(2));
    let later = now + Duration::from_secs(61);
    queue.entries.insert(
        6,
        Entry {
            context: dialogue,
            created: later,
            eligible: later,
            active: false,
            notify: Arc::new(Notify::new()),
        },
    );
    assert_eq!(
        queue.next(later),
        Some(2),
        "an aged background task eventually precedes a new dialogue"
    );
    queue.blocked.insert(2, later + WORKER_INTERVAL);
    assert_eq!(
        queue.next(later),
        Some(6),
        "age cannot grant access to a protected slot"
    );
}
