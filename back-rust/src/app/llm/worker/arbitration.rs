//! Order local contenders. Only the PostgreSQL transaction may grant
//! capacity, revalidate credentials, reserve cost and start a physical call.
use super::{Claim, InferenceOrigin, InferenceRequest, WORKER_INTERVAL};
use crate::app::{llm::store::InferenceAuthority, services::runtime_grants::GatewaySource};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Instant,
};
use tokio::sync::Notify;
use uuid::Uuid;

type Provider = Option<i32>; // Subscription accounts share the Codex pool.
static QUEUES: LazyLock<Mutex<HashMap<Provider, Queue>>> = LazyLock::new(Default::default);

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
    blocked: HashMap<u8, Instant>,
    users: HashMap<Requester, u64>,
    missions: HashMap<Uuid, u64>,
    sequence: u64,
    turn: u64,
}

impl Queue {
    fn next(&self, now: Instant) -> Option<u64> {
        if self.checking.is_some() {
            return None;
        }
        self.entries
            .iter()
            .filter(|(_, e)| {
                !e.active
                    && e.eligible <= now
                    && self
                        .blocked
                        .get(&e.context.priority)
                        .is_none_or(|until| *until <= now)
            })
            .min_by_key(|(id, e)| {
                let context = e.context;
                let age = now.saturating_duration_since(e.created).as_secs() / 30;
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
        if let Some(id) = self.next(Instant::now()) {
            self.entries[&id].notify.notify_one();
        }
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

    fn join(context: Context, id: i32, code: Option<&str>) -> Self {
        let provider = (code != Some("openai-codex")).then_some(id);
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
        true
    }

    pub(in crate::app::llm) fn defer(&self, capacity: bool) {
        let mut all = QUEUES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = all.get_mut(&self.provider) else {
            return;
        };
        queue.checking = None;
        let until = Instant::now() + WORKER_INTERVAL;
        if capacity {
            queue
                .blocked
                .insert(queue.entries[&self.id].context.priority, until);
        } else if let Some(entry) = queue.entries.get_mut(&self.id) {
            entry.eligible = until;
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
        tokio::select! {_=self.notify.notified()=>(),_=tokio::time::sleep(WORKER_INTERVAL)=>()}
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
        if entry.active {
            queue.blocked.clear();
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
        queue.signal();
    }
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
