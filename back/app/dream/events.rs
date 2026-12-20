//! Application event bindings. The producer owns the outer transaction.
//! Only delayed destinations cross the durable boundary.
use crate::core::{
    events::{Direct, Fact, Level, Publisher, Registry, Rule},
    http::ApiError,
    websocket,
};
use crate::app::{file_share::pdf_insights, signals::Changes};
use axum::Extension;
use serde_json::{Value, json};
use socketioxide::SocketIo;
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    Arc, Mutex, OnceLock, RwLock,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::Notify;
use uuid::Uuid;

pub(super) mod api;
mod propagation;
pub(super) mod queue;

pub(crate) const FILE_CREATED: &str = "file.created";
pub(crate) const FILE_RENAMED: &str = "file.renamed";
pub(crate) const FILE_DELETED: &str = "file.deleted";
pub(crate) const ATTACHED: &str = "attachment.linked";
pub(crate) const DETACHED: &str = "attachment.unlinked";
pub(crate) const GRANTED: &str = "share.granted";
pub(crate) const REVOKED: &str = "share.revoked";
pub(crate) const GRANT_CHANGED: &str = "share.changed";
pub(crate) const GAINED: &str = "file.access_gained";
pub(crate) const LOST: &str = "file.access_lost";
pub(crate) const CHANGED: &str = "file.access_changed";
pub(crate) const OBSERVED: &str = "file.observed";
pub(crate) const VERSION_CHANGED: &str = "file.external_change_confirmed";
pub(crate) const METADATA_CHANGED: &str = "file.metadata_changed";
pub(crate) const MOVED: &str = "file.external_move_confirmed";
pub(crate) const DELETED: &str = "file.external_deletion_confirmed";
pub(crate) const OBSERVATION_FAILED: &str = "file.observation_failed";
pub(crate) const INDEX_STALE: &str = "file.index.stale";
pub(crate) const INDEX_STARTED: &str = "file.index.started";
pub(crate) const INDEX_COMPLETED: &str = "file.index.completed";
pub(crate) const INDEX_FAILED: &str = "file.index.failed";
const DERIVATIVE: &str = "file.index.derivative_ready";
pub(crate) const INDEX_CANCELLED: &str = "file.index.cancelled";
pub(crate) const FOLDER_LISTED: &str = "file.folder.listed";
pub(crate) const FOLDER_RENAMED: &str = "file.folder.renamed";
pub(crate) const FOLDER_MOVED: &str = "file.folder.moved";
pub(crate) const FOLDER_DELETED: &str = "file.folder.deleted";
const INDEX: &str = "file_index";
const SLOT: &str = "dream.slot_available";
const CANDIDATE: &str = "dream.candidate_ready";
const RETRY: &str = "dream.retry_due";
const MAIL: &str = "mail.inbound.admitted";
const FILES: &str = "revalidate_files";
const MONITOR: &str = "refresh_dream";
const WAKE: &str = "wake_dream";
const RULES_CHANNEL: &str = "galaris_dream_rules";

const SOURCES: &[(&str, &[&str])] = &[
    (FILE_CREATED, &["project", "file_share"]),
    (FILE_RENAMED, &["file_share", "project"]),
    (FILE_DELETED, &["file_share", "project"]),
    (ATTACHED, &["project"]),
    (DETACHED, &["project"]),
    (GRANTED, &["project"]),
    (REVOKED, &["project"]),
    (GRANT_CHANGED, &["project"]),
    (GAINED, &["project"]),
    (CHANGED, &["project"]),
    (LOST, &["project"]),
    (SLOT, &["dream"]),
    (CANDIDATE, &["dream"]),
    (RETRY, &["dream"]),
    (MAIL, &["mail"]),
    (OBSERVED, &[INDEX]),
    (VERSION_CHANGED, &[INDEX]),
    (METADATA_CHANGED, &[INDEX]),
    (MOVED, &[INDEX]),
    (DELETED, &[INDEX]),
    (OBSERVATION_FAILED, &[INDEX]),
    (INDEX_STALE, &[INDEX]),
    (INDEX_STARTED, &[INDEX]),
    (INDEX_COMPLETED, &[INDEX]),
    (INDEX_FAILED, &[INDEX]),
    (DERIVATIVE, &["file_share"]),
    (INDEX_CANCELLED, &[INDEX]),
    (FOLDER_LISTED, &[INDEX]),
    (FOLDER_RENAMED, &[INDEX]),
    (FOLDER_MOVED, &[INDEX]),
    (FOLDER_DELETED, &[INDEX]),
];

fn index_event(event: &str) -> bool {
    SOURCES.iter().any(|(name, sources)| *name == event && sources.contains(&INDEX))
}

fn compatible(rule: &Rule, action: &str) -> bool {
    if let Some(fact) = Fact::ALL.iter().find(|f| f.name() == rule.event) {
        return rule.connection_id.is_none()
            && rule.source.as_deref().is_none_or(|s| s == fact.source())
            && action == if rule.level == Level::Immediate { WAKE } else { MONITOR };
    }
    if !SOURCES.iter().any(|(event, sources)| {
        *event == rule.event && rule.source.as_deref().is_none_or(|s| sources.contains(&s))
    }) {
        return false;
    }
    if rule.event == MAIL {
        return rule.connection_id.is_some_and(|id| id > 0) && rule.level == Level::High && action == MONITOR;
    }
    if index_event(&rule.event) {
        return rule.connection_id.is_none_or(|id| id > 0)
            && action == if rule.level == Level::Immediate { WAKE } else { MONITOR };
    }
    if rule.connection_id.is_some() {
        return false;
    }
    match (rule.event.as_str(), rule.level) {
        (DERIVATIVE, Level::Immediate) => action == WAKE,
        (DERIVATIVE, _) => action == MONITOR,
        (SLOT | CANDIDATE | RETRY, Level::Immediate) => action == WAKE,
        (SLOT | CANDIDATE | RETRY, _) => false,
        (GAINED | LOST, Level::Immediate) => action == FILES,
        (CHANGED, Level::Immediate) => false,
        (GAINED, _) if pdf_insights::is_action(action) => true,
        (_, Level::Immediate) => matches!(action, FILES | WAKE),
        _ => matches!(action, FILES | MONITOR),
    }
}

#[derive(Clone, Default)]
pub(crate) struct Engine(Arc<Inner>);

type Counts = BTreeMap<(usize, String), u64>;

/// A late commit can update only its own revision's local counters.
#[derive(Default)]
struct Installed {
    registry: Registry,
    observed: Mutex<Counts>,
}

#[derive(Default)]
struct Inner {
    registry: RwLock<Arc<Installed>>,
    instance: Option<propagation::Instance>,
    slot: Mutex<Option<bool>>,
    sockets: OnceLock<SocketIo>,
    wake: Notify,
    rules_changed: Arc<Notify>,
    launched: AtomicU64,
    failed: AtomicU64,
    duplicates: AtomicU64,
    direct_us: Mutex<VecDeque<u64>>,
}

impl Engine {
    pub(crate) fn attach(&self, sockets: SocketIo) {
        let _ = self.0.sockets.set(sockets);
    }

    pub(crate) fn rules_wakeup(&self) -> websocket::Wakeup {
        let signal = self.0.rules_changed.clone();
        websocket::Wakeup::Channel(RULES_CHANNEL, Arc::new(move |_| signal.notify_one()))
    }

    fn snapshot(&self) -> Arc<Installed> {
        self.0.registry.read().expect("event registry").clone()
    }

    fn install(&self, registry: Registry) {
        let mut current = self.0.registry.write().expect("event registry");
        if current.registry.revision < registry.revision {
            *current = Arc::new(Installed {
                registry,
                observed: Mutex::default(),
            });
            self.0.wake.notify_one();
        }
    }

    pub(super) async fn notified(&self) {
        self.0.wake.notified().await
    }

    fn signal(&self, event: &'static str) {
        let mut pending = Batch::new(Some(Extension(self.clone())));
        pending.record(event, "dream", Uuid::nil(), None, None);
        pending.dispatch();
    }

    // Only a definitive observation under the scheduler lock changes this
    // indicator. Contention on another server cannot close or reopen a slot.
    pub(super) fn observe_slot(&self, available: Option<bool>) {
        let previous = std::mem::replace(&mut *self.0.slot.lock().expect("Dream slot"), available);
        if available == Some(true) && previous != Some(true) {
            self.signal(SLOT);
        }
    }

    fn candidate_ready(&self) {
        // SQL wakes all online schedulers on commit, even if this producer
        // crashes before dispatch. Standalone workers still need a local hint.
        if !crate::app::signals::online() {
            self.0.wake.notify_one();
        }
        self.signal(CANDIDATE);
    }

    pub(super) fn retry_due(&self) {
        self.signal(RETRY);
    }

    fn invoke(&self, (action, user): (&str, i32)) -> Result<(), ()> {
        let started = std::time::Instant::now();
        self.0.launched.fetch_add(1, Ordering::Relaxed);
        let result = match action {
            WAKE => {
                self.0.wake.notify_one();
                Ok(())
            }
            FILES => self.0.sockets.get().ok_or(()).and_then(|io| websocket::invalidate_files(io, user)),
            _ => Err(()),
        };
        let elapsed = started.elapsed().as_micros() as u64;
        let mut samples = self.0.direct_us.lock().expect("direct event timings");
        if samples.len() == 1024 {
            samples.pop_front();
        }
        samples.push_back(elapsed);
        result
    }

    fn direct_metrics(&self) -> Value {
        let mut samples: Vec<_> = self.0.direct_us.lock().expect("direct event timings")
            .iter().copied().collect();
        samples.sort_unstable();
        let percentile = |p: usize| samples.get((samples.len() * p).div_ceil(100).saturating_sub(1));
        json!({
            "launched": self.0.launched.load(Ordering::Relaxed),
            "failed": self.0.failed.load(Ordering::Relaxed),
            "samples": samples.len(), "p50_us": percentile(50), "p95_us": percentile(95),
        })
    }
}

pub(crate) type Context = Option<Extension<Engine>>;

impl Publisher for Engine {
    fn stage<'a>(
        &self, db: &'a mut sqlx::PgConnection, facts: &[Fact],
    ) -> futures_util::future::BoxFuture<'a, Result<crate::core::events::Dispatch, sqlx::Error>> {
        let mut batch = Batch::new(Some(Extension(self.clone())));
        // A synchronization can confirm several distinct items of the same kind.
        for &fact in facts {
            batch.fact(fact, Uuid::new_v4());
        }
        Box::pin(async move {
            if !batch.stage(db).await? {
                return Err(sqlx::Error::Protocol("Event registry temporarily unavailable".into()));
            }
            let dispatch: crate::core::events::Dispatch = Box::new(move || batch.dispatch());
            Ok(dispatch)
        })
    }
}

#[derive(Default)]
struct Subject<'a> {
    resource: Option<Uuid>,
    recipient: Option<i32>,
    agent: Option<i32>,
    pdf: Option<&'a str>,
    binding: Option<(i32, &'a str)>,
    dream_receipt_id: Option<Uuid>,
}

pub(crate) struct Batch {
    changes: Changes,
    definition_changed: bool,
    #[cfg(test)]
    pub(super) staged_facts: Vec<Fact>,
    engine: Engine,
    snapshot: Arc<Installed>,
    observed: Counts,
    direct: Direct<(usize, &'static str, i32, &'static str)>,
    deferred: Vec<Value>,
    duplicates: u64,
    stale: bool,
    recorded: bool,
}

impl Batch {
    pub(crate) fn fact(&mut self, fact: Fact, operation: Uuid) {
        self.domain_fact(fact, operation, None);
    }

    pub(super) fn run_fact(&mut self, fact: Fact, operation: Uuid, receipt: Uuid) {
        self.domain_fact(fact, operation, Some(receipt));
    }

    /// Called only on entry into the worker, after its claim committed.
    /// Direct and observation-only rules never open a transaction here.
    pub(super) async fn start_run(
        mut self, pool: &PgPool, receipt: Uuid, token: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.run_fact(Fact::DreamRunStarted, token, receipt);
        if self.deferred.is_empty() {
            self.dispatch();
            return Ok(true);
        }
        let mut tx = pool.begin().await?;
        let owned = sqlx::query(
            "SELECT id FROM dream_receipts WHERE id=$1 AND lease_token=$2
             AND status='running' AND lease_expires_at>clock_timestamp() FOR UPDATE",
        )
        .bind(receipt)
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?;
        if owned.is_none() {
            return Ok(false);
        }
        self.commit_worker(tx).await?;
        Ok(true)
    }

    fn domain_fact(&mut self, fact: Fact, operation: Uuid, dream_receipt_id: Option<Uuid>) {
        #[cfg(test)]
        self.staged_facts.push(fact);
        self.changes.track(fact);
        self.definition_changed |= matches!(fact,
            Fact::ProcessDefinitionArchived | Fact::ProcessDefinitionCreated
            | Fact::ProcessDefinitionOwnerChanged | Fact::ProcessDefinitionRestored
            | Fact::ProcessDefinitionRevised | Fact::ProcessDefinitionRevisionRestored
            | Fact::ProcessDefinitionUpdated
        );
        // Correlation is independent of the operation key. Existing occurrence
        // identities must still suppress replays after an upgrade.
        self.record_for(fact.name(), fact.source(), operation, Subject {
            dream_receipt_id, ..Default::default()
        });
    }

    pub(crate) fn new(context: Context) -> Self {
        let engine = context.map(|e| e.0).unwrap_or_default();
        Self {
            #[cfg(test)]
            staged_facts: Vec::new(),
            changes: Changes::default(),
            definition_changed: false,
            stale: !engine.current(),
            recorded: false,
            snapshot: engine.snapshot(),
            observed: Counts::new(),
            engine,
            direct: Direct::default(),
            deferred: vec![],
            duplicates: 0,
        }
    }

    pub(crate) fn tracks_access(&self) -> bool {
        [GAINED, LOST, CHANGED]
            .iter()
            .any(|kind| self.snapshot.registry.routes(kind, "project").next().is_some())
    }

    pub(crate) fn record(
        &mut self,
        kind: &str,
        source: &'static str,
        operation: Uuid,
        resource: Option<Uuid>,
        recipient: Option<i32>,
    ) {
        self.record_for(kind, source, operation, Subject { resource, recipient, ..Default::default() });
    }

    pub(crate) fn record_agent(&mut self, kind: &str, operation: Uuid, file: Uuid, agent: i32) {
        self.record_for(kind, "project", operation, Subject {
            resource: Some(file), agent: Some(agent), ..Default::default()
        });
    }

    pub(crate) fn record_access(&mut self, kind: &str, operation: Uuid, file: Uuid, user: i32, pdf: Option<&str>) {
        self.record_for(kind, "project", operation, Subject {
            resource: Some(file), recipient: Some(user), pdf, ..Default::default()
        });
    }

    pub(crate) fn record_mail(&mut self, receipt: Uuid, agent: i32, connection: i32, proof: &str) {
        self.record_for(MAIL, "mail", receipt, Subject {
            resource: Some(receipt), agent: Some(agent), binding: Some((connection, proof)), ..Default::default()
        });
    }

    pub(crate) fn record_index(
        &mut self, kind: &str, operation: Uuid, resource: Uuid, agent: i32, connection: i32, stamp: &str,
    ) {
        self.record_for(kind, INDEX, operation, Subject {
            resource: Some(resource), agent: Some(agent), binding: Some((connection, stamp)), ..Default::default()
        });
    }

    fn record_for(
        &mut self,
        kind: &str,
        source: &'static str,
        operation: Uuid,
        subject: Subject<'_>,
    ) {
        let Subject { resource, recipient, agent, pdf, binding, dream_receipt_id } = subject;
        self.recorded = true;
        let mut branches = Vec::new();
        let connection = binding.map(|(id, _)| id);
        let mut resource_hash = if kind == DERIVATIVE { pdf } else { binding.map(|(_, proof)| proof) };
        for (index, rule, action) in self.snapshot.registry.routes(kind, source) {
            if rule.connection_id.is_some() && rule.connection_id != connection {
                continue;
            }
            let needs_pdf = pdf_insights::is_action(action);
            if (action == FILES && recipient.is_none()) || (needs_pdf && pdf.is_none()) {
                continue;
            }
            match (rule.level.priority(), action) {
                (None, WAKE) => self.direct.push((index, WAKE, 0, source)),
                (None, FILES) => {
                    if let Some(user) = recipient {
                        self.direct.push((index, FILES, user, source));
                    }
                }
                (Some(_), _) if rule.observe_only => {
                    *self.observed.entry((index, action.to_owned())).or_default() += 1;
                }
                (Some(priority), _) => {
                    if needs_pdf {
                        resource_hash = pdf;
                    }
                    branches.push(json!({"key":rule.key, "action":action, "priority":priority}));
                }
                _ => {}
            }
        }
        if !branches.is_empty() {
            let identity = format!("{source}/{kind}/{resource:?}/{recipient:?}/{agent:?}");
            let id = Uuid::new_v5(&operation, identity.as_bytes());
            self.deferred
                .push(json!({"id":id, "kind":kind, "source":source,
                "resource":resource, "recipient":recipient, "agent":agent, "resource_hash":resource_hash,
                "connection":connection, "dream_receipt_id":dream_receipt_id, "branches":branches}));
        }
    }

    fn dispatch(mut self) {
        self.changes.committed();
        #[cfg(test)]
        Fact::report_committed(&self.staged_facts);
        let errors = self.direct.dispatch(|(index, action, user, source)| {
            let original = &self.snapshot.registry.rules()[index];
            if original.observe_only {
                *self.observed.entry((index, action.to_owned())).or_default() += 1;
                return Ok(());
            }
            // Hold the read guard until invocation so a suspension cannot be
            // acknowledged in the gap between the last check and the effect.
            let live = self.engine.0.registry.read().expect("event registry");
            if self.stale || !self.engine.current() {
                return Err(());
            }
            if live.registry.revision != self.snapshot.registry.revision
                && !live.registry.routes(&original.event, source).any(|(_, rule, candidate)| {
                    !rule.observe_only
                        && rule.key == original.key
                        && rule.level == Level::Immediate
                        && rule.connection_id == original.connection_id
                        && candidate == action
                })
            {
                return Ok(());
            }
            self.engine.invoke((action, user))
        });
        if !self.observed.is_empty() {
            let mut counts = self.snapshot.observed.lock().expect("event observations");
            for (key, count) in self.observed {
                *counts.entry(key).or_default() += count;
            }
        }
        self.engine
            .0
            .failed
            .fetch_add(errors as u64, Ordering::Relaxed);
        if self.duplicates > 0 {
            self.engine.0.duplicates.fetch_add(self.duplicates, Ordering::Relaxed);
        }
        if !self.deferred.is_empty() {
            self.engine.candidate_ready();
        } else if self.definition_changed && !crate::app::signals::online() {
            self.engine.0.wake.notify_one();
        }
    }

    pub(crate) async fn commit(self, tx: Transaction<'_, Postgres>) -> Result<(), ApiError> {
        self.commit_with(tx, |tx| async { Ok(tx.commit().await?) }).await
    }

    pub(crate) async fn commit_worker(
        mut self, mut tx: Transaction<'_, Postgres>,
    ) -> Result<(), sqlx::Error> {
        if !self.stage(&mut tx).await? {
            return Err(sqlx::Error::Protocol("Event registry temporarily unavailable".into()));
        }
        tx.commit().await?;
        self.dispatch();
        Ok(())
    }

    /// Keep staged bytes anonymous until every database admission succeeds.
    /// The callback owns the outer commit, including any storage compensation.
    pub(crate) async fn commit_with<'a, F: Future<Output = Result<(), ApiError>>>(
        mut self,
        mut tx: Transaction<'a, Postgres>,
        commit: impl FnOnce(Transaction<'a, Postgres>) -> F,
    ) -> Result<(), ApiError> {
        if !self.stage(&mut tx).await? {
            return Err(ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "Event registry temporarily unavailable",
            ));
        }
        commit(tx).await?;
        self.dispatch();
        Ok(())
    }

    async fn stage(&mut self, db: &mut sqlx::PgConnection) -> Result<bool, sqlx::Error> {
        if self.recorded && (self.stale || !self.engine.current()) {
            return Ok(false);
        }
        self.changes.stage(db).await?;
        if !self.deferred.is_empty() {
            let admitted = queue::admit(db, self.snapshot.registry.revision as i32, &self.deferred).await?;
            self.duplicates = self.deferred.len() as u64 - admitted;
            if admitted == 0 {
                // A replay of an already admitted command created no new candidate.
                self.deferred.clear();
            }
        }
        // A definition revision can need projection without a delivery rule.
        // A nonempty admission already staged the same wakeup in its INSERT.
        if self.definition_changed && self.deferred.is_empty() {
            websocket::notify(db, "dream.wake", None, Value::Null).await?;
        }
        Ok(true)
    }
}

pub(crate) const EVENTS: websocket::EventPolicy = websocket::EventPolicy {
    subject: "file",
    privileges: &["FILE_ACCESS", "FILE_EDIT"],
    explicit_subscription: &["invalidate"],
    allow: |_, actor, action, room, data| {
        Box::pin(async move {
            Ok(
                (action == "invalidate" && room.is_none() && data["recipient"] == actor.user.id)
                    .then(|| json!({})),
            )
        })
    },
};

#[cfg(test)]
pub(crate) async fn deliver_next_refresh(pool: &PgPool) -> Result<(i16, String), sqlx::Error> {
    let token = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let delivery = queue::claim(&mut tx, token, 30).await?.unwrap();
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    assert!(queue::apply(&mut tx, &delivery, token, None, &mut Batch::new(None)).await.unwrap());
    let result = sqlx::query_as("SELECT priority,coalesce(reason,status)
        FROM dream_event_deliveries WHERE id=$1 AND action='refresh_dream'")
        .bind(delivery.id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(result)
}

#[test]
fn event_launch_domain_signals_are_source_bound_and_payload_free() {
    let mut names: std::collections::BTreeSet<_> = SOURCES.iter().map(|(name, _)| *name).collect();
    for &fact in Fact::ALL {
        let engine = Engine::default();
        assert!(names.insert(fact.name()), "Duplicate event {}", fact.name());
        let mut rules = Vec::new();
        for level in [Level::Immediate, Level::High, Level::Normal, Level::Low] {
            let action = if level == Level::Immediate { WAKE } else { MONITOR };
            let mut rule = Rule {
                key: format!("signal.{}", rules.len()), event: fact.name().to_owned(),
                enabled: true, source: Some(fact.source().to_owned()), level, observe_only: false,
                actions: vec![action.to_owned()], connection_id: None,
            };
            assert!(compatible(&rule, action));
            assert!(!compatible(&rule, FILES));
            assert!(!compatible(&rule, if action == WAKE { MONITOR } else { WAKE }));
            rules.push(rule.clone());
            rule.source = Some("unrelated".to_owned());
            assert!(!compatible(&rule, action));
        }
        let registry = Registry::compile(1, rules, compatible).unwrap();
        engine.install(registry);
        let mut batch = Batch::new(Some(Extension(engine.clone())));
        batch.fact(fact, Uuid::new_v4());
        assert_eq!(batch.deferred.len(), 1);
        let item = &batch.deferred[0];
        assert_eq!(item["kind"], fact.name());
        assert_eq!(item["source"], fact.source());
        assert_eq!(item["branches"].as_array().unwrap().len(), 3);
        for key in ["agent", "recipient", "resource", "resource_hash", "connection"] {
            assert!(item[key].is_null());
        }
        assert_eq!(engine.0.launched.load(Ordering::Relaxed), 0);
        batch.dispatch();
        assert_eq!(engine.0.launched.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn event_launch_without_database_or_scheduler() {
    let engine = Engine::default();
    let rules = serde_json::from_value(json!([
        {"key":"upload","enabled":true,"event":"file.created","level":"immediate",
            "actions":["revalidate_files","wake_dream"]},
        {"key":"slot","enabled":true,"event":"dream.slot_available","level":"immediate",
            "actions":["wake_dream"]}
    ])).unwrap();
    let registry = Registry::compile(1, rules, compatible).unwrap();
    engine.install(registry);
    let mutation = |recipient| {
        let mut batch = Batch::new(Some(Extension(engine.clone())));
        batch.record(FILE_CREATED, "file_share", Uuid::new_v4(), None, recipient);
        assert!(batch.deferred.is_empty());
        batch
    };
    drop(mutation(Some(1)));
    assert_eq!(engine.0.launched.load(Ordering::Relaxed), 0);
    // Missing socket transport fails in isolation. The wake signal still runs.
    mutation(Some(1)).dispatch();
    assert_eq!(engine.0.failed.load(Ordering::Relaxed), 1);
    assert_eq!(engine.0.launched.load(Ordering::Relaxed), 2);
    // An absent user cannot receive an invalidation.
    mutation(None).dispatch();
    engine.observe_slot(Some(true));
    engine.observe_slot(Some(true));
    assert_eq!(engine.0.launched.load(Ordering::Relaxed), 4);
    assert_eq!(engine.0.failed.load(Ordering::Relaxed), 1);
}
