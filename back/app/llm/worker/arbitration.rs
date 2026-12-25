//! Order local contenders. Only the PostgreSQL transaction may grant
//! capacity, revalidate credentials, reserve cost and start a physical call.
use super::{Claim, InferenceOrigin, InferenceRequest, WORKER_INTERVAL};
use crate::{
    app::{
        llm::store::{Changes, InferenceAuthority},
        services::runtime_grants::GatewaySource,
        signals, work,
    },
    core::websocket::Wakeup,
};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Provider = Option<i32>; // Subscription accounts share the Codex pool.
static QUEUES: LazyLock<Mutex<HashMap<Provider, Queue>>> = LazyLock::new(Default::default);

/// Each release, including a recovered permit on another server, only
/// authorizes a fresh admission attempt. No notice creates a queue.
pub(crate) fn capacity_wakeup() -> Wakeup {
    Wakeup::Channel("llm_provider_capacity", Arc::new(|payload| {
        let mut queues = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(payload) = payload else {
            // A release may have committed between LISTEN intervals.
            for queue in queues.values_mut() {
                queue.capacity_changed();
            }
            return;
        };
        let provider = match payload {
            "0" => None,
            _ => match payload.parse::<i32>() {
                Ok(id) if id > 0 => Some(id),
                _ => return,
            },
        };
        if let Some(queue) = queues.get_mut(&provider) {
            queue.capacity_changed();
        }
    }))
}

/// Waiting does not own a call yet, but it does own an inference lease.
/// Subscribe before checking the lease and the current source for the first time.
pub(in crate::app::llm) struct Controls {
    changes: Changes,
    work: Option<work::Control>,
    deadline: Option<DateTime<Utc>>,
}

impl Controls {
    pub(in crate::app::llm) fn new(pool: &PgPool, claim: &Claim, work: Option<Uuid>) -> Self {
        let work = work.or_else(|| match &claim.authority.work_gateway.as_ref()?.source {
            GatewaySource::Work { work, .. } => Some(*work),
            GatewaySource::Deep { .. } => None,
        });
        Self {
            changes: Changes::new(claim.lease.inference_id),
            work: work.map(|id| work::Control::subscribe(pool, id)),
            deadline: claim.deadline_at,
        }
    }

    pub(in crate::app::llm) async fn wait(&mut self, ticket: &Ticket, stop: &CancellationToken) {
        // The inference lease is 30s. Renew it and recheck source grants even
        // if the provider stays full. PostgreSQL decides actual expiry.
        let mut delay = signals::fallback(WORKER_INTERVAL).min(Duration::from_secs(5));
        if let Some(deadline) = self.deadline {
            let remaining = (deadline - Utc::now()).to_std().unwrap_or(WORKER_INTERVAL);
            delay = delay.min(remaining);
        }
        tokio::select! {
            biased;
            _ = stop.cancelled() => {}
            _ = self.changes.changed() => {}
            _ = async { self.work.as_mut().expect("guarded").changed().await },
                if self.work.is_some() => {}
            _ = tokio::time::sleep(delay) => {}
            _ = ticket.wake() => {}
        }
    }
}

#[derive(Clone, Copy)]
struct Context {
    user: Option<i32>,
    mission: Uuid,
    owner: Uuid,
    priority: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Requester {
    User(i32),
    Mission(Uuid),
}

impl Context {
    // Server-owned child operations have a standalone transport but share
    // their parent's scheduling identity. Correlation fields, user prompts
    // and client-selected purpose strings cannot elevate priority.
    fn standalone(&mut self, authority: &InferenceAuthority, agent: Option<i32>) -> Option<Uuid> {
        if !authority.authenticated_direct {
            if let Some(run) = crate::app::llm::process::call_owner(authority) {
                self.owner = run;
                return None;
            }
            if let (Some(kind), Some(id)) = (
                authority.source_kind.as_deref(),
                authority.source_id.as_deref(),
            ) {
                if authority.origin_claim.is_some()
                    && let Ok(source) = Uuid::parse_str(id)
                {
                    match kind {
                        super::tools::process::SOURCE if self.owner == source => {
                            self.priority = 1;
                            return None;
                        }
                        super::tools::summary::SOURCE => return Some(source),
                        _ => {}
                    }
                }
                self.owner = Uuid::new_v5(
                    &Uuid::NAMESPACE_OID,
                    format!("source:{kind}\0{id}").as_bytes(),
                );
                return None;
            }
        }
        if let Some(agent) = agent {
            self.owner = Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("agent:{agent}").as_bytes());
        } else if let Some(user) = self.user {
            self.owner = personal_owner(user);
        }
        None
    }

    async fn read(
        pool: &PgPool,
        claim: &Claim,
        request: &InferenceRequest,
    ) -> Result<Self, sqlx::Error> {
        let user = claim.authority.requester_user_id;
        let mut context = Self {
            user,
            mission: request.run_id,
            owner: request.run_id,
            priority: 2,
        };
        let work = match request.origin {
            InferenceOrigin::Work { work_id, .. } => Some(work_id),
            InferenceOrigin::Standalone => {
                match claim.authority.work_gateway.as_ref().map(|g| &g.source) {
                    Some(GatewaySource::Work { work, .. }) => Some(*work),
                    Some(GatewaySource::Deep { session }) => {
                        context.owner = *session;
                        None
                    }
                    None => context.standalone(
                        &claim.authority,
                        claim.request["agent_id"]
                            .as_i64()
                            .and_then(|id| i32::try_from(id).ok()),
                    ),
                }
            }
            InferenceOrigin::Conversation { round_id } => {
                context.owner = round_id;
                context.priority = 1;
                None
            }
            InferenceOrigin::Deep { session_id, .. } => {
                context.owner = session_id;
                None
            }
        };
        context.mission = context.owner;
        if let Some(work) = work {
            let (root, requester) = crate::app::work::inference::admission_root(pool, work)
                .await?
                .unwrap_or((work, None));
            context.owner = work;
            context.mission = root;
            context.user = requester.or(user);
        }
        Ok(context)
    }

    fn requester(self) -> Requester {
        self.user
            .map_or(Requester::Mission(self.mission), Requester::User)
    }
}

fn personal_owner(user: i32) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("user:{user}").as_bytes())
}

struct Entry {
    context: Context,
    created: Instant,
    eligible: Instant,
    active: bool,
    notify: Arc<Notify>,
}

#[derive(Default)]
struct Queue {
    entries: HashMap<u64, Entry>,
    checking: Option<u64>,
    released_while_checking: bool,
    blocked: HashMap<u8, Instant>,
    users: HashMap<Requester, u64>,
    missions: HashMap<Uuid, u64>,
    sequence: u64,
    turn: u64,
}

impl Queue {
    fn eligible_at(&self, entry: &Entry) -> Instant {
        self.blocked
            .get(&entry.context.priority)
            .copied()
            .unwrap_or(entry.eligible)
            .max(entry.eligible)
    }

    fn next(&self, now: Instant) -> Option<u64> {
        if self.checking.is_some() {
            return None;
        }
        self.entries
            .iter()
            .filter(|(_, e)| !e.active && self.eligible_at(e) <= now)
            .min_by_key(|(id, e)| {
                let context = e.context;
                let age = now.saturating_duration_since(e.created).as_secs()
                    / crate::app::llm::store::PRIORITY_AGE_SECONDS as u64;
                let mut users = 0;
                let mut missions = 0;
                let mut owners = 0;
                for other in self.entries.values().filter(|a| a.active) {
                    users += usize::from(other.context.requester() == context.requester());
                    missions += usize::from(other.context.mission == context.mission);
                    owners += usize::from(other.context.owner == context.owner);
                }
                (
                    u64::from(context.priority).saturating_sub(age),
                    users,
                    self.users.get(&context.requester()).copied().unwrap_or(0),
                    missions,
                    self.missions.get(&context.mission).copied().unwrap_or(0),
                    owners,
                    **id,
                )
            })
            .map(|(id, _)| *id)
    }

    fn signal(&self) {
        if self.checking.is_some() {
            return;
        }
        let next = self.next(Instant::now()).map(|id| &self.entries[&id]);
        // The previous waiter may have been cancelled or the fallback
        // shortened on listener loss. Ensure somebody owns the earliest
        // retry timer even if no ticket is eligible yet.
        if let Some(entry) = next.or_else(|| {
            self.entries.values().filter(|e| !e.active)
                .min_by_key(|e| self.eligible_at(e))
        }) {
            entry.notify.notify_one();
        }
    }

    fn capacity_changed(&mut self) {
        self.blocked.clear();
        // A release can commit after the SQL count but before defer(true).
        // In that interval next() cannot select anyone until checking ends.
        self.released_while_checking = self.checking.is_some();
        self.signal();
    }
}

pub(in crate::app::llm) struct Ticket {
    provider: Provider,
    id: u64,
    notify: Arc<Notify>,
}

impl Ticket {
    pub(in crate::app::llm) async fn enqueue(
        pool: &PgPool,
        claim: &Claim,
        request: &InferenceRequest,
        id: i32,
        code: Option<&str>,
    ) -> Result<Self, sqlx::Error> {
        let context = Context::read(pool, claim, request).await?;
        Ok(Self::join(context, id, code))
    }

    pub(in crate::app::llm) fn personal(
        user: i32,
        priority: u8,
        id: i32,
        code: Option<&str>,
    ) -> Self {
        let owner = personal_owner(user);
        Self::join(
            Context {
                user: Some(user),
                priority,
                mission: owner,
                owner,
            },
            id,
            code,
        )
    }

    pub(in crate::app::llm) fn embedded(user: Option<i32>, owner: Uuid, provider: i32) -> Self {
        Self::join(Context { user, priority: 2, mission: owner, owner }, provider, None)
    }

    fn join(context: Context, id: i32, code: Option<&str>) -> Self {
        let provider = (code != Some("openai-chatgpt")).then_some(id);
        let notify = Arc::new(Notify::new());
        let mut all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let queue = all.entry(provider).or_default();
        queue.sequence += 1;
        let id = queue.sequence;
        let created = Instant::now();
        queue.entries.insert(
            id,
            Entry {
                context,
                created,
                eligible: created,
                active: false,
                notify: notify.clone(),
            },
        );
        Self {
            provider,
            id,
            notify,
        }
    }

    pub(in crate::app::llm) fn try_turn(&self) -> bool {
        let mut all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = all.get_mut(&self.provider) else {
            return false;
        };
        if queue.next(Instant::now()) != Some(self.id) {
            return false;
        }
        queue.checking = Some(self.id);
        queue.released_while_checking = false;
        true
    }

    pub(in crate::app::llm) fn defer(&self, capacity: bool) {
        let mut all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = all.get_mut(&self.provider) else {
            return;
        };
        queue.checking = None;
        if capacity {
            if !queue.released_while_checking {
                // One recovery probe per class, including for older writers.
                let until = Instant::now() + signals::fallback(WORKER_INTERVAL);
                queue.blocked.insert(queue.entries[&self.id].context.priority, until);
            }
        } else if let Some(entry) = queue.entries.get_mut(&self.id) {
            // Budget contention is local to this request and has no notice.
            entry.eligible = Instant::now() + WORKER_INTERVAL;
        }
        queue.signal();
    }

    pub(in crate::app::llm) fn admitted(&self) {
        let mut all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = all.get_mut(&self.provider) else {
            return;
        };
        queue.checking = None;
        if let Some(entry) = queue.entries.get_mut(&self.id) {
            entry.active = true;
            queue.turn += 1;
            queue.users.insert(entry.context.requester(), queue.turn);
            queue.missions.insert(entry.context.mission, queue.turn);
        }
        queue.signal();
    }

    pub(in crate::app::llm) async fn wake(&self) {
        loop {
            let until = {
                let all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
                let queue = &all[&self.provider];
                let eligible = queue.eligible_at(&queue.entries[&self.id]);
                let now = Instant::now();
                if eligible > now {
                    Some(eligible)
                } else {
                    if let Some(id) = queue.next(now) {
                        if id == self.id {
                            return;
                        }
                        // Age or cancellations may have changed the winner.
                        queue.entries[&id].notify.notify_one();
                    }
                    None
                }
            };
            // notify_one retains a release between the locked check and this
            // wait. A stale notice cannot bypass class or budget eligibility.
            if let Some(until) = until {
                let _ = tokio::time::timeout_at(until.into(), self.notify.notified()).await;
            } else {
                self.notify.notified().await;
            }
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = all.get_mut(&self.provider) else {
            return;
        };
        let Some(entry) = queue.entries.remove(&self.id) else {
            return;
        };
        if queue.entries.is_empty() {
            all.remove(&self.provider);
            return;
        }
        if queue.checking == Some(self.id) {
            queue.checking = None
        }
        let owner = entry.context;
        if !queue
            .entries
            .values()
            .any(|e| e.context.requester() == owner.requester())
        {
            queue.users.remove(&owner.requester());
        }
        if !queue
            .entries
            .values()
            .any(|e| e.context.mission == owner.mission)
        {
            queue.missions.remove(&owner.mission);
        }
        if entry.active {
            queue.capacity_changed();
        } else {
            queue.signal();
        }
    }
}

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
