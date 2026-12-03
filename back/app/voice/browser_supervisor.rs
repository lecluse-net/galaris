//! In-process browser call ownership across signalling and physical close.

use std::{
    collections::HashMap,
    fmt::Write as _,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ring::rand::{SecureRandom, SystemRandom};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{sleep, timeout},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    owner: i32,
    agent: i32,
    connection: i32,
    canonical_room: String,
    external_room: String,
}

impl Binding {
    pub fn new(
        owner: i32,
        agent: i32,
        connection: i32,
        canonical_room: &str,
        external_room: &str,
    ) -> Option<Self> {
        (owner > 0
            && agent > 0
            && connection > 0
            && !canonical_room.is_empty()
            && !external_room.trim().is_empty()
            && external_room.chars().count() <= 512)
            .then(|| Self {
                owner,
                agent,
                connection,
                canonical_room: canonical_room.to_owned(),
                external_room: external_room.to_owned(),
            })
    }

    pub fn owner(&self) -> i32 {
        self.owner
    }
    pub fn agent(&self) -> i32 {
        self.agent
    }
    pub fn connection(&self) -> i32 {
        self.connection
    }
    pub fn canonical_room(&self) -> &str {
        &self.canonical_room
    }
    pub fn external_room(&self) -> &str {
        &self.external_room
    }
}

pub struct Offer {
    pub sdp: String,
    pub language: String,
}

pub struct Answer {
    pub sdp: String,
}

pub struct Candidate {
    pub value: Option<String>,
    pub mid: Option<String>,
    pub line: Option<u16>,
}

impl Candidate {
    fn valid(&self) -> bool {
        self.value.as_ref().is_none_or(|value| {
            value.chars().count() <= 16_384
                && value
                    .strip_prefix("candidate:")
                    .is_some_and(|body| !body.is_empty())
                && !value.contains(['\n', '\r', '\0'])
        }) && self
            .mid
            .as_ref()
            .is_none_or(|mid| mid.chars().count() <= 128)
            && self.line.is_none_or(|line| line <= 1024)
    }
}

/// No guest may be created before the supervisor obtains the only reservation
/// for the canonical room. An adapter's constructor must not start media I/O.
pub trait Peer: Send + Sync + 'static {
    type Error: Send;

    fn negotiate(&self, offer: Offer) -> impl Future<Output = Result<Answer, Self::Error>> + Send;
    fn add_candidate(
        &self,
        candidate: Candidate,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn ended(&self) -> impl Future<Output = ()> + Send;

    /// Resolve only after the actual peer has stopped and released local media.
    /// A remote disconnect is a reason to close, not proof of local teardown.
    /// If closure is unconfirmed, keep awaiting rather than returning success.
    fn close(&self) -> impl Future<Output = ()> + Send;
}

pub trait Guard: Send + Sync + 'static {
    /// Re-evaluate the exact room, current caller grant and effective engine
    /// availability in an independent branch, without ever waiting on audio.
    fn allows(&self, binding: &Binding) -> impl Future<Output = bool> + Send;

    /// Accept only an answer the real peer produced, with a gathered relay
    /// where deployment policy requires it.
    fn admits_answer(&self, answer: &Answer) -> bool;
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub signalling: Duration,
    pub check_interval: Duration,
    pub check_deadline: Duration,
    pub stop_receipt: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    InvalidOffer,
    Busy,
    Denied,
    NegotiationFailed,
    MissingRelay,
    PeerEnded,
    Gone,
    InvalidCandidates,
    CandidateRejected,
    Internal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveCall {
    pub call_id: String,
    pub started_at: f64,
}

pub struct Started {
    pub call: ActiveCall,
    pub answer: Answer,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Inactive,
    Closed,
    Unconfirmed,
}

#[derive(Clone, Copy)]
enum Phase {
    Negotiating,
    Active(f64),
    Closing(Option<f64>),
    Closed,
}

impl Phase {
    fn started(self) -> Option<f64> {
        match self {
            Self::Active(stamp) | Self::Closing(Some(stamp)) => Some(stamp),
            _ => None,
        }
    }
}

struct Work {
    candidates: Vec<Candidate>,
    result: oneshot::Sender<Result<(), Rejection>>,
}

struct Slot {
    binding: Binding,
    id: String,
    phase: watch::Sender<Phase>,
    stop: watch::Sender<bool>,
    candidate_queue: mpsc::Sender<Work>,
}

#[derive(Clone)]
pub struct Supervisor {
    slots: Arc<Mutex<HashMap<String, Arc<Slot>>>>,
    timing: Timing,
}

impl Supervisor {
    pub fn new(timing: Timing) -> Self {
        Self {
            slots: Arc::new(Mutex::new(HashMap::new())),
            timing,
        }
    }

    /// Never reuse a previous call ID, even when the same room and browser
    /// reconnect. The deduplication key is separate from the signalling ID.
    fn reserve(&self, binding: Binding) -> Result<(Arc<Slot>, mpsc::Receiver<Work>), Rejection> {
        let mut slots = self.slots.lock().map_err(|_| Rejection::Internal)?;
        if slots.contains_key(binding.canonical_room()) {
            return Err(Rejection::Busy);
        }
        let mut random = [0; 16];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| Rejection::Internal)?;
        let mut id = format!("voice-{}-{}-", binding.agent(), binding.connection());
        for byte in random {
            write!(id, "{byte:02x}").map_err(|_| Rejection::Internal)?;
        }
        let (phase, _) = watch::channel(Phase::Negotiating);
        let (stop, _) = watch::channel(false);
        let (candidate_queue, work) = mpsc::channel(8);
        let slot = Arc::new(Slot {
            binding,
            id,
            phase,
            stop,
            candidate_queue,
        });
        slots.insert(slot.binding.canonical_room().to_owned(), slot.clone());
        Ok((slot, work))
    }

    fn slot(&self, binding: &Binding) -> Option<Arc<Slot>> {
        self.slots
            .lock()
            .ok()?
            .get(binding.canonical_room())
            .filter(|slot| &slot.binding == binding)
            .cloned()
    }

    fn remove(&self, slot: &Arc<Slot>) {
        if let Ok(mut slots) = self.slots.lock()
            && slots
                .get(slot.binding.canonical_room())
                .is_some_and(|current| Arc::ptr_eq(current, slot))
        {
            slots.remove(slot.binding.canonical_room());
        }
        slot.phase.send_replace(Phase::Closed);
    }

    pub async fn start<P: Peer, G: Guard>(
        &self,
        binding: Binding,
        offer: Offer,
        guard: G,
        make_peer: impl FnOnce() -> Result<P, P::Error> + Send + 'static,
    ) -> Result<Started, Rejection> {
        if offer.sdp.is_empty()
            || offer.sdp.chars().count() > 1_000_000
            || !(2..=10).contains(&offer.language.chars().count())
        {
            return Err(Rejection::InvalidOffer);
        }
        let (slot, work) = self.reserve(binding)?;
        let (answer, response) = oneshot::channel();
        let owner = self.clone();
        tokio::spawn(async move { owner.run(slot, work, answer, offer, guard, make_peer).await });
        response.await.map_err(|_| Rejection::Internal)?
    }

    pub fn active(&self, binding: &Binding) -> Option<ActiveCall> {
        let slot = self.slot(binding)?;
        let started_at = slot.phase.borrow().started()?;
        Some(ActiveCall {
            call_id: slot.id.clone(),
            started_at,
        })
    }

    pub async fn candidates(
        &self,
        binding: &Binding,
        id: &str,
        candidates: Vec<Candidate>,
    ) -> Result<(), Rejection> {
        if !(1..=50).contains(&candidates.len()) || !candidates.iter().all(Candidate::valid) {
            return Err(Rejection::InvalidCandidates);
        }
        let slot = self
            .slot(binding)
            .filter(|slot| slot.id == id && matches!(*slot.phase.borrow(), Phase::Active(_)))
            .ok_or(Rejection::Gone)?;
        let (result, response) = oneshot::channel();
        slot.candidate_queue
            .try_send(Work { candidates, result })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => Rejection::Busy,
                mpsc::error::TrySendError::Closed(_) => Rejection::Gone,
            })?;
        timeout(self.timing.signalling, response)
            .await
            .map_err(|_| Rejection::CandidateRejected)?
            .map_err(|_| Rejection::Gone)?
    }

    pub async fn stop(&self, binding: &Binding, id: &str) -> Stop {
        let Some(slot) = self.slot(binding).filter(|slot| slot.id == id) else {
            return Stop::Inactive;
        };
        let mut proof = slot.phase.subscribe();
        slot.stop.send_replace(true);
        match timeout(
            self.timing.stop_receipt,
            proof.wait_for(|phase| matches!(phase, Phase::Closed)),
        )
        .await
        {
            Ok(Ok(_)) => Stop::Closed,
            _ => Stop::Unconfirmed,
        }
    }

    async fn allowed(&self, guard: &impl Guard, binding: &Binding) -> bool {
        timeout(self.timing.check_deadline, guard.allows(binding))
            .await
            .unwrap_or(false)
    }

    async fn run<P: Peer>(
        self,
        slot: Arc<Slot>,
        mut work: mpsc::Receiver<Work>,
        mut response: oneshot::Sender<Result<Started, Rejection>>,
        offer: Offer,
        guard: impl Guard,
        make_peer: impl FnOnce() -> Result<P, P::Error>,
    ) {
        let mut stop = slot.stop.subscribe();
        let allowed = tokio::select! {
            biased;
            _ = response.closed() => false,
            _ = stop.wait_for(|stopping| *stopping) => false,
            allowed = self.allowed(&guard, &slot.binding) => allowed,
        };
        if !allowed {
            self.remove(&slot);
            let _ = response.send(Err(Rejection::Denied));
            return;
        }
        let Ok(peer) = make_peer() else {
            self.remove(&slot);
            let _ = response.send(Err(Rejection::NegotiationFailed));
            return;
        };
        let negotiated = tokio::select! {
            biased;
            _ = response.closed() => Err(Rejection::Gone),
            _ = stop.wait_for(|stopping| *stopping) => Err(Rejection::Gone),
            _ = peer.ended() => Err(Rejection::PeerEnded),
            answer = async {
                let answer = timeout(self.timing.signalling, peer.negotiate(offer)).await
                    .map_err(|_| Rejection::NegotiationFailed)?.map_err(|_| Rejection::NegotiationFailed)?;
                if answer.sdp.is_empty() || !guard.admits_answer(&answer) { return Err(Rejection::MissingRelay); }
                if !self.allowed(&guard, &slot.binding).await { return Err(Rejection::Denied); }
                Ok(answer)
            } => answer,
        };
        match negotiated {
            Ok(answer) => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64();
                let started = Started {
                    call: ActiveCall {
                        call_id: slot.id.clone(),
                        started_at: now,
                    },
                    answer,
                };
                slot.phase.send_replace(Phase::Active(now));
                if response.send(Ok(started)).is_ok() {
                    tokio::select! {
                        biased;
                        _ = stop.wait_for(|stopping| *stopping) => (),
                        _ = peer.ended() => (),
                        _ = async {
                            loop {
                                sleep(self.timing.check_interval).await;
                                if !self.allowed(&guard, &slot.binding).await { break; }
                            }
                        } => (),
                        _ = async {
                            while let Some(Work { candidates, result }) = work.recv().await {
                                if result.is_closed() { continue; }
                                let decision = async {
                                    for candidate in candidates {
                                        if *slot.stop.borrow() { return Err(Rejection::Gone); }
                                        peer.add_candidate(candidate).await.map_err(|_| Rejection::CandidateRejected)?;
                                    }
                                    Ok(())
                                }.await;
                                let _ = result.send(decision);
                            }
                        } => (),
                    }
                }
            }
            Err(error) => {
                let _ = response.send(Err(error));
            }
        }
        drop(work);
        let started = (*slot.phase.borrow()).started();
        slot.phase.send_replace(Phase::Closing(started));
        peer.close().await;
        self.remove(&slot);
    }
}

#[cfg(test)]
#[path = "browser_supervisor_tests.rs"]
mod tests;
