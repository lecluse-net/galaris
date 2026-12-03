//! Browser Voice entry points for the qualified direct Chat cascade.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{delete, get, post},
};
use galaris_authorize::role_privileges::{lock_effective_privilege, lock_selected_role};
use galaris_chat::{
    browser_call_admission::{self as admission, RoomAdmission},
    browser_call_ice::{self as ice, IcePolicy},
    standalone_room_read::Caller,
};
use galaris_database::{
    Connection, Error, PgConnection, PgPool, Postgres, Settings, Transaction, query_scalar,
};
use galaris_http::{ApplicationReads, deployment_encryption, reject_method, secure_routes};
use galaris_llm::{
    standalone_conversation as llm, standalone_speech as tts, standalone_transcription as stt,
};
use galaris_params::ParameterEncryption;
use galaris_user::access::{AccessIdentity, BoundCredential, lock_bound_credential};
use galaris_voice::{
    browser_supervisor::{
        ActiveCall, Answer, Binding, Candidate, Guard, Offer, Rejection, Stop, Supervisor, Timing,
    },
    ice_deployment::{IceDeployment, TurnMode},
    rtc_ice, rtc_peer,
    standalone_voice_session::{SessionAuthority, Terminal, VoiceSession},
};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    sync::{oneshot, watch},
    time::{sleep, timeout},
};

use crate::browser_voice_loop::{self as voice, Environment};

const CALL: &[&str] = admission::PRIVILEGES;
const CALL_BODY_LIMIT: usize = 4_100_000;
const CHECK_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    Active,
    Stopping,
    Ended,
}

impl CallStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Stopping => "stopping",
            Self::Ended => "ended",
        }
    }
}

pub struct CallNotice {
    pub room_id: String,
    pub call_id: String,
    pub status: CallStatus,
}

/// The application supplies a non-blocking typed channel to its Chat Socket
/// owner. Neither an HTTP payload nor a bus message governs the RTC attempt.
pub type CallSink = Arc<dyn Fn(CallNotice) + Send + Sync>;

struct Deployment {
    settings: IceDeployment,
    policy: IcePolicy,
}

impl Deployment {
    fn from_environment() -> Option<Self> {
        let settings = IceDeployment::from_environment().ok()?;
        let input = settings.policy_input();
        let mode = match input.mode {
            TurnMode::Embedded => ice::TurnMode::Embedded,
            TurnMode::External => ice::TurnMode::External,
            TurnMode::Disabled => ice::TurnMode::Disabled,
        };
        let policy = IcePolicy::from_configuration(ice::Configuration {
            application_env: input.application_env,
            application_host: input.application_host,
            mode,
            configured_urls: input.configured_urls,
            turn_host: input.turn_host,
            turn_port: input.turn_port,
            relay_ip: input.relay_ip,
            secret: input.secret,
            ttl_seconds: input.ttl_seconds,
        })
        .ok()?;
        Some(Self { settings, policy })
    }

    fn peer(&self, user: i32) -> Option<rtc_peer::Configuration> {
        let providers = self.policy.for_peer(user, now()).ok()?;
        let ordered = providers
            .into_iter()
            .flat_map(|servers| {
                servers.urls.into_iter().map(move |url| rtc_ice::Server {
                    url,
                    username: servers.username.clone(),
                    credential: servers.credential.clone(),
                })
            })
            .collect();
        self.settings.peer_configuration(ordered).ok()
    }
}

#[derive(PartialEq, Eq)]
struct Credential {
    user: i32,
    role: Option<i32>,
    assignment: Option<i32>,
    bound: BoundCredential,
}

impl Credential {
    fn from_identity(identity: &AccessIdentity) -> Self {
        Self {
            user: identity.user_id,
            role: identity.role_id,
            assignment: identity.assignment_id,
            bound: identity.bound_credential().clone(),
        }
    }

    async fn lock(&self, tx: &mut Transaction<'_, Postgres>) -> Result<bool, Error> {
        if !lock_bound_credential(tx, self.user, &self.bound).await? {
            return Ok(false);
        }
        if let Some(role) = self.role
            && !lock_selected_role(tx, self.user, role)
                .await?
                .is_some_and(|grant| self.assignment.is_none_or(|id| id == grant.assignment_id))
        {
            return Ok(false);
        }
        lock_effective_privilege(tx, self.user, self.role, CALL[0]).await
    }
}

struct Authority {
    credentials: Arc<Credential>,
    binding: Binding,
    voice_session: OnceLock<String>,
}

impl Authority {
    async fn prove(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        binding: &Binding,
    ) -> Result<bool, Error> {
        if &self.binding != binding
            || binding.owner() != self.credentials.user
            || !self.credentials.lock(tx).await?
        {
            return Ok(false);
        }
        let codes = [CALL[0].to_owned()];
        if !admission::lock_admitted(
            tx,
            Caller {
                user: binding.owner(),
                codes: &codes,
            },
            binding,
        )
        .await?
        {
            return Ok(false);
        }
        if let Some(session) = self.voice_session.get() {
            return query_scalar(
                "SELECT EXISTS(SELECT FROM public.voice_sessions WHERE id=$1::text::uuid AND status='ACTIVE'
                    AND messenger_room_id=$2::text::uuid AND requester_user_id=$3 AND deleted_at IS NULL)",
            ).bind(session).bind(binding.canonical_room()).bind(binding.owner()).fetch_one(&mut **tx).await;
        }
        Ok(true)
    }
}

impl SessionAuthority for Authority {
    async fn allows(&self, db: &mut PgConnection, binding: &Binding) -> Result<bool, Error> {
        // A savepoint if called from an effect transaction. Its short locks
        // stay with that transaction through commit, never through an await
        // on a transport or a provider.
        let mut tx = db.begin().await?;
        let allowed = self.prove(&mut tx, binding).await?;
        tx.commit().await?;
        Ok(allowed)
    }
}

struct RtcGuard {
    env: Arc<Environment<Authority>>,
    deployment: Arc<Deployment>,
}

impl Guard for RtcGuard {
    async fn allows(&self, binding: &Binding) -> bool {
        let Ok(mut db) = self.env.db.acquire().await else {
            return false;
        };
        SessionAuthority::allows(&self.env.authority, &mut db, binding)
            .await
            .unwrap_or(false)
    }

    fn admits_answer(&self, answer: &Answer) -> bool {
        self.deployment.policy.admits_answer(&answer.sdp)
    }
}

struct Live {
    binding: Binding,
    call_id: String,
    credentials: Arc<Credential>,
    voice_session: String,
    stop: watch::Sender<bool>,
}

struct Registry {
    accepting: bool,
    live: HashMap<String, Arc<Live>>,
}

struct Shared {
    api: ApplicationReads,
    writer: PgPool,
    settings: Settings,
    encryption: Option<Arc<ParameterEncryption>>,
    deployment: Option<Arc<Deployment>>,
    peers: Supervisor,
    registry: Mutex<Registry>,
    stopped: watch::Sender<bool>,
    jobs: watch::Sender<usize>,
    events: CallSink,
}

#[derive(Clone)]
pub struct Runtime(Arc<Shared>);

impl Runtime {
    /// Missing or unsupported Voice settings only make Voice unavailable.
    /// They do not change another Chat surface or select a different codec.
    pub fn new(
        api: ApplicationReads,
        writer: PgPool,
        settings: Settings,
        events: CallSink,
    ) -> Self {
        Self(Arc::new(Shared {
            api,
            writer,
            settings,
            encryption: deployment_encryption(),
            deployment: Deployment::from_environment().map(Arc::new),
            peers: Supervisor::new(Timing {
                signalling: Duration::from_secs(16),
                check_interval: Duration::from_millis(250),
                check_deadline: CHECK_DEADLINE,
                stop_receipt: Duration::from_secs(3),
            }),
            registry: Mutex::new(Registry {
                accepting: true,
                live: HashMap::new(),
            }),
            stopped: watch::channel(false).0,
            jobs: watch::channel(0).0,
            events,
        }))
    }

    /// The composition root stops ingress and awaits all tracked call
    /// owners. A task still negotiating also observes the shutdown gate.
    pub async fn shutdown(&self) {
        if let Ok(mut state) = self.0.registry.lock() {
            state.accepting = false;
        }
        self.0.stopped.send_replace(true);
        let _ = self.0.jobs.subscribe().wait_for(|jobs| *jobs == 0).await;
    }

    fn job(&self) -> Option<Job> {
        let state = self.0.registry.lock().ok()?;
        if !state.accepting {
            return None;
        }
        self.0.jobs.send_modify(|jobs| *jobs += 1);
        Some(Job(self.clone()))
    }

    fn live(&self, binding: &Binding) -> Option<Arc<Live>> {
        self.0
            .registry
            .lock()
            .ok()?
            .live
            .get(binding.canonical_room())
            .filter(|live| &live.binding == binding)
            .cloned()
    }

    fn notify(&self, binding: &Binding, id: &str, status: CallStatus) {
        (self.0.events)(CallNotice {
            room_id: binding.canonical_room().into(),
            call_id: id.into(),
            status,
        })
    }
}

struct Job(Runtime);
impl Drop for Job {
    fn drop(&mut self) {
        self.0
            .0
            .jobs
            .send_modify(|jobs| *jobs = jobs.saturating_sub(1));
    }
}

struct Registration(Runtime, Arc<Live>);
impl Drop for Registration {
    fn drop(&mut self) {
        let room = self.1.binding.canonical_room();
        if let Ok(mut state) = self.0.0.registry.lock()
            && state
                .live
                .get(room)
                .is_some_and(|live| Arc::ptr_eq(live, &self.1))
        {
            state.live.remove(room);
        }
    }
}

pub fn router(runtime: Runtime) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/rooms/{room_id}/calls",
                post(start).fallback(reject_method),
            )
            .route(
                "/api/chat/rooms/{room_id}/calls/status",
                get(status).fallback(reject_method),
            )
            .route(
                "/api/chat/rooms/{room_id}/calls/active",
                get(active).fallback(reject_method),
            )
            .route(
                "/api/chat/rooms/{room_id}/calls/{call_id}/candidates",
                post(candidates).fallback(reject_method),
            )
            .route(
                "/api/chat/rooms/{room_id}/calls/{call_id}",
                delete(stop).fallback(reject_method),
            )
            .layer(DefaultBodyLimit::max(CALL_BODY_LIMIT))
            .with_state(runtime),
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn detail(status: StatusCode, message: &'static str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn missing() -> Response {
    detail(StatusCode::NOT_FOUND, "Resource not found.")
}
fn internal() -> Response {
    detail(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Voice call is unavailable.",
    )
}
fn unavailable() -> Response {
    detail(
        StatusCode::SERVICE_UNAVAILABLE,
        "Agent voice calling is not configured.",
    )
}
fn bad_input() -> Response {
    detail(StatusCode::UNPROCESSABLE_ENTITY, "Invalid WebRTC request.")
}
fn ok() -> Response {
    Json(json!({"ok":true})).into_response()
}

fn failure(error: Rejection) -> Response {
    match error {
        Rejection::Busy => detail(StatusCode::CONFLICT, "A voice call is already active."),
        Rejection::Denied | Rejection::Gone => missing(),
        Rejection::InvalidCandidates | Rejection::InvalidOffer | Rejection::CandidateRejected => {
            bad_input()
        }
        Rejection::MissingRelay | Rejection::PeerEnded | Rejection::NegotiationFailed => detail(
            StatusCode::SERVICE_UNAVAILABLE,
            "The voice relay is temporarily unavailable.",
        ),
        Rejection::Internal => internal(),
    }
}

async fn room(
    runtime: &Runtime,
    headers: &HeaderMap,
    room: &str,
    start: bool,
) -> Result<(RoomAdmission, Arc<Credential>), Response> {
    let mut pg = runtime
        .0
        .api
        .pool()
        .acquire()
        .await
        .map_err(|_| internal())?;
    let checked = runtime
        .0
        .api
        .authorize_context_on(&mut pg, headers, CALL)
        .await?;
    let room = galaris_storage::legacy_read::native_resource_id(room).map_err(|_| missing())?;
    let caller = Caller {
        user: checked.identity.user_id,
        codes: &checked.codes,
    };
    let selected = if start {
        admission::for_start(&mut pg, caller, &room)
            .await
            .map(|scope| {
                scope.map(|binding| RoomAdmission {
                    binding,
                    enabled: true,
                    agent_available: true,
                })
            })
    } else {
        admission::room(&mut pg, caller, &room).await
    }
    .map_err(|_| internal())?;
    Ok((
        selected.map_err(|error| match error {
            admission::Rejection::ChatDisabled => {
                detail(StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled.")
            }
            admission::Rejection::Denied => {
                detail(StatusCode::FORBIDDEN, "Voice call is not permitted.")
            }
            _ => missing(),
        })?,
        Arc::new(Credential::from_identity(&checked.identity)),
    ))
}

/// Check the exact native cascade with its real credential semantics.
/// Resource availability is a local DB check, not a ping to a provider.
async fn compatible_profile(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    encryption: &ParameterEncryption,
) -> Result<bool, Error> {
    if llm::voice_profile::select(tx, agent, false, |secret| {
        encryption.decrypt_credential(secret).ok()
    }).await?.is_none() {
        return Ok(false);
    }
    let stt::Selection::Model(transcription) = stt::model(tx, agent).await? else {
        return Ok(false);
    };
    let mut voices = tts::agent_selections(tx, &[agent]).await?;
    let Some((_, tts::Selection::Voice(speaker))) = voices.pop() else {
        return Ok(false);
    };
    Ok([
        transcription.encrypted_key.as_str(),
        speaker.encrypted_key(),
    ]
    .into_iter()
    .all(|secret| {
        encryption.decrypt_credential(secret).is_ok_and(|value| {
            let key = value.trim();
            !key.is_empty() && HeaderValue::from_str(&format!("Bearer {key}")).is_ok()
        })
    }))
}

async fn profile_ready(runtime: &Runtime, binding: &Binding) -> bool {
    let Some(encryption) = &runtime.0.encryption else {
        return false;
    };
    if galaris_voice::silero_vad::embedded_model().is_err() {
        return false;
    }
    timeout(CHECK_DEADLINE, async {
        let mut tx = runtime.0.writer.begin().await?;
        let ready = compatible_profile(&mut tx, binding.agent(), encryption).await?;
        tx.commit().await?;
        Ok::<_, Error>(ready)
    })
    .await
    .is_ok_and(|result| matches!(result, Ok(true)))
}

async fn status(
    State(runtime): State<Runtime>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (room, _) = match room(&runtime, &headers, &id, false).await {
        Ok(current) => current,
        Err(denial) => return denial,
    };
    let Some(ice) = runtime
        .0
        .deployment
        .as_ref()
        .filter(|ice| ice.policy.network_available())
    else {
        return Json(json!({"available":false,"ice_servers":[]})).into_response();
    };
    let servers = ice
        .policy
        .for_browser(room.binding.owner(), now())
        .unwrap_or_default();
    let available = room.agent_available
        && ice.peer(room.binding.owner()).is_some()
        && profile_ready(&runtime, &room.binding).await;
    Json(json!({"available":available,"ice_servers":servers})).into_response()
}

async fn active(
    State(runtime): State<Runtime>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (room, _) = match room(&runtime, &headers, &id, false).await {
        Ok(current) => current,
        Err(denial) => return denial,
    };
    let attempt = runtime.live(&room.binding).and_then(|live| {
        runtime
            .0
            .peers
            .active(&room.binding)
            .filter(|attempt| attempt.call_id == live.call_id)
    });
    Json(attempt.map(|active| json!({"call_id":active.call_id,"started_at":active.started_at})))
        .into_response()
}

fn french() -> String {
    "fr".into()
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum OfferType {
    #[default]
    Offer,
}

#[derive(Deserialize)]
struct OfferBody {
    sdp: String,
    #[serde(default, rename = "type")]
    _kind: OfferType,
    #[serde(default = "french")]
    language: String,
}

async fn start(
    State(runtime): State<Runtime>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<OfferBody>, JsonRejection>,
) -> Response {
    let (room, credentials) = match room(&runtime, &headers, &id, true).await {
        Ok(current) => current,
        Err(denial) => return denial,
    };
    let Ok(Json(body)) = body else {
        return bad_input();
    };
    if body.sdp.is_empty()
        || body.sdp.len() > CALL_BODY_LIMIT
        || body.sdp.chars().count() > 1_000_000
        || !(2..=10).contains(&body.language.chars().count())
        || body.language.contains('\0')
    {
        return bad_input();
    }
    let Some(deployment) = runtime
        .0
        .deployment
        .as_ref()
        .filter(|ice| ice.policy.network_available())
        .cloned()
    else {
        return unavailable();
    };
    let Some(peer_config) = deployment.peer(room.binding.owner()) else {
        return unavailable();
    };
    let Some(encryption) = runtime.0.encryption.clone() else {
        return unavailable();
    };
    let Ok(detector) = voice::silero_classifier() else {
        return unavailable();
    };
    let Some(job) = runtime.job() else {
        return unavailable();
    };
    let binding = room.binding;
    let env = Arc::new(Environment {
        db: runtime.0.writer.clone(),
        settings: runtime.0.settings.clone(),
        encryption,
        authority: Authority {
            credentials,
            binding: binding.clone(),
            voice_session: OnceLock::new(),
        },
    });
    let (reply, result) = oneshot::channel();
    tokio::spawn(start_owned(
        runtime,
        job,
        binding,
        body,
        env,
        deployment,
        peer_config,
        detector,
        reply,
    ));
    result.await.unwrap_or_else(|_| internal())
}

async fn shutdown_signal(signal: &mut watch::Receiver<bool>) {
    let _ = signal.wait_for(|signal| *signal).await;
}

async fn wait_for_pair(runtime: &Runtime, binding: &Binding, id: &str) {
    while runtime.0.peers.stop(binding, id).await == Stop::Unconfirmed {
        sleep(Duration::from_millis(50)).await;
    }
}

async fn start_owned(
    runtime: Runtime,
    _job: Job,
    binding: Binding,
    body: OfferBody,
    env: Arc<Environment<Authority>>,
    deployment: Arc<Deployment>,
    configuration: rtc_peer::Configuration,
    detector: galaris_voice::silero_vad::Detector,
    reply: oneshot::Sender<Response>,
) {
    let mut shutdown = runtime.0.stopped.subscribe();
    let ready = timeout(CHECK_DEADLINE, async {
        let mut tx = env.db.begin().await?;
        let live = env.authority.prove(&mut tx, &binding).await?
            && compatible_profile(&mut tx, binding.agent(), &env.encryption).await?;
        tx.commit().await?;
        Ok::<_, Error>(live)
    })
    .await
    .is_ok_and(|value| matches!(value, Ok(true)));
    if !ready || *shutdown.borrow() || reply.is_closed() {
        let _ = reply.send(unavailable());
        return;
    }
    let language = body.language;
    // Keep ownership of the supervisor's bounded negotiation even if the
    // HTTP client disappears. Dropping only its signalling future would
    // leave shutdown unable to await the spawned peer's physical teardown.
    let opened = rtc_peer::start(
        &runtime.0.peers,
        binding.clone(),
        Offer {
            sdp: body.sdp,
            language: language.clone(),
        },
        RtcGuard {
            env: env.clone(),
            deployment: deployment.clone(),
        },
        configuration,
    )
    .await;
    let pair = match opened {
        Ok(pair) => pair,
        Err(error) => {
            let _ = reply.send(failure(error));
            return;
        }
    };
    let ActiveCall { call_id, .. } = pair.signalling.call;
    let sdp = deployment
        .policy
        .with_embedded_relay_alias(&pair.signalling.answer.sdp);
    if !deployment.policy.admits_answer(&sdp)
        || !profile_ready(&runtime, &binding).await
        || *shutdown.borrow()
        || reply.is_closed()
    {
        drop(pair.media);
        wait_for_pair(&runtime, &binding, &call_id).await;
        let _ = reply.send(unavailable());
        return;
    }
    let session = VoiceSession::open(&env.settings, binding.clone(), &env.authority).await;
    let Ok(Some(session)) = session else {
        drop(pair.media);
        wait_for_pair(&runtime, &binding, &call_id).await;
        let _ = reply.send(unavailable());
        return;
    };
    let _ = env.authority.voice_session.set(session.id().to_owned());
    let live = Arc::new(Live {
        binding: binding.clone(),
        call_id: call_id.clone(),
        credentials: env.authority.credentials.clone(),
        voice_session: session.id().into(),
        stop: watch::channel(false).0,
    });
    let registered = if let Ok(mut state) = runtime.0.registry.lock()
        && state.accepting
        && !reply.is_closed()
        && !state.live.contains_key(binding.canonical_room())
    {
        state
            .live
            .insert(binding.canonical_room().into(), live.clone());
        true
    } else {
        false
    };
    if !registered {
        drop(pair.media);
        wait_for_pair(&runtime, &binding, &call_id).await;
        let _ = session.finish(Terminal::Cancelled, None).await;
        let _ = reply.send(unavailable());
        return;
    }
    let registration = Registration(runtime.clone(), live.clone());
    runtime.notify(&binding, &call_id, CallStatus::Active);
    if reply
        .send(
            (
                StatusCode::CREATED,
                Json(json!({
                    "call_id":call_id,"sdp":sdp,"type":"answer","created":true,
                })),
            )
                .into_response(),
        )
        .is_err()
    {
        live.stop.send_replace(true);
    }
    let engine = voice::run(
        env,
        binding.clone(),
        session,
        language,
        &runtime.0.peers,
        &call_id,
        pair.media,
        detector,
        live.stop.subscribe(),
    );
    tokio::pin!(engine);
    let mut user_stop = live.stop.subscribe();
    tokio::select! {
        biased;
        _ = shutdown_signal(&mut shutdown) => {
            live.stop.send_replace(true);
            runtime.notify(&binding, &call_id, CallStatus::Stopping);
            let _ = engine.await;
        }
        _ = shutdown_signal(&mut user_stop) => {
            runtime.notify(&binding, &call_id, CallStatus::Stopping);
            let _ = engine.await;
        }
        _ = &mut engine => {}
    }
    wait_for_pair(&runtime, &binding, &call_id).await;
    drop(registration);
    runtime.notify(&binding, &call_id, CallStatus::Ended);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CandidateBody {
    candidate: Option<String>,
    sdp_mid: Option<String>,
    sdp_m_line_index: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CandidateBatch {
    candidates: Vec<CandidateBody>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CandidateInput {
    Batch(CandidateBatch),
    Single(CandidateBody),
}

impl CandidateInput {
    fn into_candidates(self) -> Vec<Candidate> {
        let values = match self {
            Self::Batch(batch) => batch.candidates,
            Self::Single(item) => vec![item],
        };
        values
            .into_iter()
            .map(|item| Candidate {
                value: item.candidate,
                mid: item.sdp_mid,
                line: item.sdp_m_line_index,
            })
            .collect()
    }
}

async fn candidates(
    State(runtime): State<Runtime>,
    Path((room_id, call_id)): Path<(String, String)>,
    headers: HeaderMap,
    input: Result<Json<CandidateInput>, JsonRejection>,
) -> Response {
    let (room, credentials) = match room(&runtime, &headers, &room_id, false).await {
        Ok(current) => current,
        Err(denial) => return denial,
    };
    let Some(live) = runtime.live(&room.binding).filter(|live| {
        live.call_id == call_id && live.credentials == credentials && !*live.stop.borrow()
    }) else {
        return missing();
    };
    let Ok(Json(input)) = input else {
        return bad_input();
    };
    let active = timeout(CHECK_DEADLINE, async {
        let mut tx = runtime.0.writer.begin().await?;
        let authority = Authority {
            credentials,
            binding: room.binding.clone(),
            voice_session: OnceLock::from(live.voice_session.clone()),
        };
        let valid = authority.prove(&mut tx, &room.binding).await?;
        tx.commit().await?;
        Ok::<_, Error>(valid)
    })
    .await
    .is_ok_and(|result| matches!(result, Ok(true)));
    if !active {
        return missing();
    }
    match runtime
        .0
        .peers
        .candidates(&room.binding, &live.call_id, input.into_candidates())
        .await
    {
        Ok(()) => ok(),
        Err(error) => failure(error),
    }
}

async fn stop(
    State(runtime): State<Runtime>,
    Path((room_id, call_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let (room, credentials) = match room(&runtime, &headers, &room_id, false).await {
        Ok(current) => current,
        Err(denial) => return denial,
    };
    if let Some(live) = runtime
        .live(&room.binding)
        .filter(|live| live.call_id == call_id && live.credentials == credentials)
    {
        live.stop.send_replace(true);
    }
    ok()
}
