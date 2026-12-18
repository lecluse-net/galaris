use std::{
    panic::{AssertUnwindSafe, resume_unwind},
    sync::Mutex,
};

use axum::http::StatusCode;
use futures_util::FutureExt;
use reqwest::{Client, Url};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Postgres, Transaction};
use tokio::{sync::oneshot, task::JoinHandle};

use super::*;

mod mixed;
mod next_turn;
mod prior_turn;
mod remember;
use crate::app::{
    harness::{checkpoint::Checkpoint, claude::PendingToolSession},
    llm::rig::provider_transport,
    services::{authorization_read_router, team_directory::DirectoryRead},
};

const TOOL_USE: &str = "toolu_synthetic_browser_approval";
const PROMPT: &str = "Recherche une équipe de qualification dans l’annuaire.";
const ANSWER: &str = "Réponse synthétique après décision.";
const DENIED: &str = "The human authorization did not permit this tool call.";
const FIRST_MEMBER: &str = "Alpha personne synthétique";
const PRIVATE_EMAIL: &str = "synthetic-members-ask-private";

#[derive(Clone, Copy)]
enum Scenario {
    Direct(DirectoryRead),
    ListThen(DirectoryRead),
}

impl Scenario {
    fn read(self) -> DirectoryRead {
        match self {
            Self::Direct(read) | Self::ListThen(read) => read,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserDecision {
    Approve,
    Deny,
    RevokeListAfterApproval,
    RememberApprove,
    RememberDeny,
    RememberThenEdit,
    RememberThenCancel,
}

struct ProviderProbe {
    read: DirectoryRead,
    search: String,
    team_id: i32,
    first_member_id: Option<i32>,
    mixed: Option<mixed::RosterLock>,
    generation: Mutex<Vec<Value>>,
    count: AtomicUsize,
}

impl ProviderProbe {
    fn arguments(&self) -> Value {
        match self.read {
            DirectoryRead::List => json!({"search":self.search,"limit":1}),
            DirectoryRead::Members => json!({"team_id":self.team_id,"kind":"user","limit":1}),
            DirectoryRead::Agents => json!({"team_id":self.team_id,"limit":1}),
        }
    }

    fn setup_generations(&self) -> usize {
        if self.mixed.is_some() { 2 } else { 1 }
    }

    fn prompt(&self) -> String {
        match self.read {
            DirectoryRead::List => PROMPT.to_owned(),
            DirectoryRead::Members => format!("Consulte les membres de l’équipe {}.", self.team_id),
            DirectoryRead::Agents => format!("Consulte les agents de l’équipe {}.", self.team_id),
        }
    }

    fn traffic(&self) -> (usize, usize) {
        (
            self.generation.lock().unwrap().len(),
            self.count.load(Ordering::SeqCst),
        )
    }
}

async fn provider_messages(
    State(probe): State<Arc<ProviderProbe>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let index = {
        let mut requests = probe.generation.lock().unwrap();
        requests.push(request);
        requests.len() - 1
    };
    let call = match &probe.mixed {
        Some(_) if index == 0 => Some((
            mixed::LIST_CALL,
            DirectoryRead::List,
            json!({"search":probe.search,"limit":1}),
        )),
        Some(lock) if index == 1 => {
            lock.acquire(&probe).await;
            Some((TOOL_USE, probe.read, probe.arguments()))
        }
        None if index == 0 => Some((TOOL_USE, probe.read, probe.arguments())),
        _ => None,
    };
    provider_answer(index, call, ANSWER)
}

fn provider_answer(
    index: usize,
    call: Option<(&str, DirectoryRead, Value)>,
    answer: &str,
) -> impl IntoResponse + use<> {
    let (block, delta, reason) = if let Some((id, read, arguments)) = call {
        (
            json!({"type":"tool_use","id":id,"name":read.wire_name(),"input":{}}),
            json!({"type":"input_json_delta","partial_json":arguments.to_string()}),
            "tool_use",
        )
    } else {
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":answer}),
            "end_turn",
        )
    };
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":format!("msg_synthetic_approval_{index}"),
            "role":"assistant","model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ];
    let body: String = frames
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    ([("content-type", "text/event-stream")], body)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_resumes_after_browser_approval_or_denial() {
    qualify_browser_decisions(
        Scenario::Direct(DirectoryRead::List),
        &[BrowserDecision::Approve, BrowserDecision::Deny],
    )
    .await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_resumes_members_after_browser_approval_or_denial() {
    qualify_browser_decisions(
        Scenario::Direct(DirectoryRead::Members),
        &[BrowserDecision::Approve, BrowserDecision::Deny],
    )
    .await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_resumes_agents_after_browser_approval_or_denial() {
    qualify_browser_decisions(
        Scenario::Direct(DirectoryRead::Agents),
        &[BrowserDecision::Approve, BrowserDecision::Deny],
    )
    .await;
}

async fn qualify_browser_decisions(scenario: Scenario, decisions: &[BrowserDecision]) {
    let pool = test_pool().await;
    let binary = PathBuf::from(
        std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path"),
    );
    let version = tokio::process::Command::new(&binary)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout)
            .split_whitespace()
            .next(),
        Some("2.1.328")
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for &decision in decisions {
        exercise_decision(&pool, &encryption, &binary, client, scenario, decision).await;
    }
}

async fn exercise_decision(
    pool: &PgPool,
    encryption: &Arc<Encryption>,
    binary: &Path,
    client: &Client,
    scenario: Scenario,
    browser_decision: BrowserDecision,
) {
    let root = Scratch::new();
    let read = scenario.read();
    let search = Uuid::new_v4().simple().to_string();
    let team_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name,description)
         VALUES($1,'Qualification synthétique') RETURNING id",
    )
    .bind(format!("Équipe synthétique {search}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let first_member_id = match read {
        DirectoryRead::List => None,
        DirectoryRead::Members => Some(seed_members(pool, team_id, &search).await),
        DirectoryRead::Agents => None,
    };
    let (mixed, roster_lock) = match scenario {
        Scenario::ListThen(_) => {
            let (sender, receiver) = oneshot::channel();
            (
                Some(mixed::RosterLock::new(pool.clone(), sender)),
                Some(receiver),
            )
        }
        _ => (None, None),
    };
    let probe = Arc::new(ProviderProbe {
        read,
        search,
        team_id,
        first_member_id,
        mixed,
        generation: Mutex::new(Vec::new()),
        count: AtomicUsize::new(0),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = Router::new()
        .route("/v1/messages", post(provider_messages))
        .route(
            "/v1/messages/count_tokens",
            post(|State(probe): State<Arc<ProviderProbe>>| async move {
                probe.count.fetch_add(1, Ordering::SeqCst);
                Json(json!({"input_tokens":11}))
            }),
        )
        .with_state(probe.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let room = Room::create(pool, &format!("http://{address}/v1")).await;
    let provider_id = room.provider_id;
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api', api_key=$2 WHERE id=$1")
        .bind(provider_id)
        .bind(encryption.encrypt("synthetic-browser-approval-credential"))
        .execute(pool)
        .await
        .unwrap();

    let cancellation = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let gateway = embedded_anthropic::routes()
        .merge(authorization_read_router::routes())
        .merge(crate::core::user::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            gateway.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary.to_owned(),
            root.path().to_owned(),
            Url::parse(&format!("{web}/api/llm/anthropic")).unwrap(),
        ),
    );
    let mut queue = Queue {
        pool: pool.clone(),
        encryption: encryption.clone(),
        executor,
        running: None,
    };
    queue.start();
    let outcome = AssertUnwindSafe(qualify(
        BrowserFixture {
            pool,
            encryption,
            room,
            probe,
            client,
            web: &web,
            browser_decision,
            roster_lock,
        },
        &mut queue,
    ))
    .catch_unwind()
    .await;
    cancellation.cancel();
    let shutdown = queue.stop().await;
    server.abort();
    upstream.abort();
    sqlx::query("UPDATE llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider_id)
        .execute(pool)
        .await
        .unwrap();
    if let Err(failure) = outcome {
        resume_unwind(failure);
    }
    shutdown.expect("Claude queue did not stop");
}

struct Queue {
    pool: PgPool,
    encryption: Arc<Encryption>,
    executor: Arc<ClaudeExecution>,
    running: Option<(CancellationToken, JoinHandle<()>)>,
}

impl Queue {
    fn start(&mut self) {
        assert!(self.running.is_none());
        let cancellation = CancellationToken::new();
        let worker = tokio::spawn(claude_queue::serve(
            self.pool.clone(),
            self.encryption.clone(),
            self.executor.clone(),
            cancellation.clone(),
        ));
        self.running = Some((cancellation, worker));
    }

    async fn stop(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Some((cancellation, mut worker)) = self.running.take() {
            cancellation.cancel();
            match tokio::time::timeout(Duration::from_secs(8), &mut worker).await {
                Ok(joined) => joined?,
                Err(timeout) => {
                    worker.abort();
                    return Err(timeout.into());
                }
            }
        }
        Ok(())
    }
}

async fn seed_members(pool: &PgPool, team_id: i32, search: &str) -> i32 {
    sqlx::query_scalar(
        "WITH fixture AS (
           INSERT INTO public.users (email,hashed_password,display_name,is_active)
           VALUES ($1,'fixture',$2,true),($3,'fixture','Zulu personne synthétique',true)
           RETURNING id,display_name
        ), membership AS (INSERT INTO public.team_users(team_id,user_id) SELECT $4,id FROM fixture)
        SELECT id FROM fixture WHERE display_name=$2",
    )
    .bind(format!("{PRIVATE_EMAIL}-{search}@example.invalid"))
    .bind(FIRST_MEMBER)
    .bind(format!("members-ask-second-{search}@example.invalid"))
    .bind(team_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn browser_token(pool: &PgPool, room: &Room, client: &Client, web: &str) -> String {
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("fixture-claude-approval-{}", room.id))
        .fetch_one(pool)
        .await
        .unwrap();
    let grants = sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','PERMISSION_DECIDE','PERMISSION_REVOKE')",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(grants.rows_affected(), 3);
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(room.requester)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let cookie = Uuid::new_v4().simple().to_string();
    sqlx::query("INSERT INTO public.user_refresh_sessions (user_id,family_id,token_hash,expires_at,created_at)
         VALUES($1,$2,$3,clock_timestamp()+interval '10 minutes',clock_timestamp())")
        .bind(room.requester).bind(Uuid::new_v4().to_string())
        .bind(hex::encode(Sha256::digest(cookie.as_bytes()))).execute(pool).await.unwrap();
    let refreshed = client
        .post(format!("{web}/api/auth/refresh"))
        .header("origin", web)
        .header("cookie", format!("galaris_refresh={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    refreshed.json::<Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .into()
}

#[derive(Debug, FromRow, PartialEq, Eq)]
struct Decision {
    id: Uuid,
    capability_name: String,
    status: String,
    decision_source: Option<String>,
    claimed: bool,
    encrypted_receipt: Option<String>,
}

async fn decision(pool: &PgPool, deep: &DeepClaim) -> Decision {
    sqlx::query_as("SELECT id, capability_name, status, decision_source, claimed_at IS NOT NULL AS claimed, encrypted_receipt
         FROM public.service_action_authorizations WHERE context_key=$1")
        .bind(format!("deep:{}:submission:{}", deep.session_id, deep.submission_id))
        .fetch_one(pool).await.unwrap()
}

async fn operations(pool: &PgPool, deep: &DeepClaim) -> (i64, i64, i64, i64) {
    sqlx::query_as("SELECT
         (SELECT count(*) FROM public.deep_submissions WHERE session_id=$1),
         (SELECT count(*) FROM public.llm_inferences WHERE authority->>'source_kind'='conversation' AND authority->>'source_id'=$2),
         (SELECT count(*) FROM public.llm_calls WHERE deep_session_id=$1 AND deep_submission_id=$3),
         (SELECT count(*) FROM public.service_action_authorizations WHERE context_key=$2)")
        .bind(deep.session_id)
        .bind(format!("deep:{}:submission:{}", deep.session_id, deep.submission_id))
        .bind(deep.submission_id)
        .fetch_one(pool).await.unwrap()
}

async fn directory_read_waiting(pool: &PgPool, relation: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_locks WHERE relation=$1::text::regclass
                        AND mode='AccessShareLock' AND NOT granted)",
    )
    .bind(relation)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn tool_uses(pool: &PgPool, deep: &DeepClaim) -> Value {
    sqlx::query_scalar(
        "SELECT inference_admission->'tool_calls_used' FROM public.deep_submissions WHERE id=$1",
    )
    .bind(deep.submission_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn public_tools(pool: &PgPool, deep: &DeepClaim) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT tool FROM public.llm_calls c
         CROSS JOIN LATERAL jsonb_array_elements(c.tool_calls) WITH ORDINALITY AS tools(tool,pos)
         WHERE c.deep_submission_id=$1 AND c.agent_run_id=$1
         ORDER BY c.started_at,c.id,pos",
    )
    .bind(deep.submission_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

struct BrowserFixture<'a> {
    pool: &'a PgPool,
    encryption: &'a Encryption,
    room: Room,
    probe: Arc<ProviderProbe>,
    client: &'a Client,
    web: &'a str,
    browser_decision: BrowserDecision,
    roster_lock: Option<oneshot::Receiver<Transaction<'static, Postgres>>>,
}

async fn qualify(fixture: BrowserFixture<'_>, queue: &mut Queue) {
    let BrowserFixture {
        pool,
        encryption,
        room,
        probe,
        client,
        web,
        browser_decision,
        roster_lock,
    } = fixture;
    let approved = !matches!(
        browser_decision,
        BrowserDecision::Deny | BrowserDecision::RememberDeny
    );
    let remember = matches!(
        browser_decision,
        BrowserDecision::RememberApprove
            | BrowserDecision::RememberDeny
            | BrowserDecision::RememberThenEdit
            | BrowserDecision::RememberThenCancel
    );
    let prefix = probe.mixed.is_some();
    let before_pause = probe.setup_generations();
    let token = browser_token(pool, &room, client, web).await;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING id",
    )
    .bind(room.agent_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,$2,true,'ask')",
    )
    .bind(connection)
    .bind(probe.read.name())
    .execute(pool)
    .await
    .unwrap();
    if probe.read == DirectoryRead::Agents {
        sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
            .bind(room.agent_id)
            .bind(probe.team_id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
            VALUES($1,'team_members',false,'disabled')")
            .bind(connection).execute(pool).await.unwrap();
    }
    if probe.read != DirectoryRead::List {
        sqlx::query(
            "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
             VALUES($1,'team_list',$2,$3)",
        )
        .bind(connection)
        .bind(prefix)
        .bind(if prefix { "enabled" } else { "disabled" })
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE agents SET agent_driver='claude_embedded' WHERE id=$1")
        .bind(room.agent_id)
        .execute(pool)
        .await
        .unwrap();
    let (mut deep, anchor) = room.deep(pool, DeepDriver::ClaudeEmbedded).await;
    deep.request_limit = Some((before_pause + 1).try_into().unwrap());
    sqlx::query(
        "UPDATE deep_submissions SET inference_admission=inference_admission || $2 WHERE id=$1",
    )
    .bind(deep.submission_id)
    .bind(json!({"request_limit":deep.request_limit,"tool_call_limit":before_pause,"tool_calls_used":0}))
    .execute(pool)
    .await
    .unwrap();
    let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    request.prompt = probe.prompt();
    request.deadline_seconds = Some(90.0);
    let store = InferenceStore::new(pool.clone());

    // A speculative tool read would block here. The proposal and a refusal
    // must finish even while the directory remains inaccessible to the queue.
    let (lock_statement, relation) = match probe.read {
        DirectoryRead::List => (
            "LOCK TABLE public.agent_groups IN ACCESS EXCLUSIVE MODE NOWAIT",
            "public.agent_groups",
        ),
        DirectoryRead::Members => (
            "LOCK TABLE public.team_users IN ACCESS EXCLUSIVE MODE NOWAIT",
            "public.team_users",
        ),
        DirectoryRead::Agents => (
            "LOCK TABLE public.agent_teams IN ACCESS EXCLUSIVE MODE NOWAIT",
            "public.agent_teams",
        ),
    };
    let mut directory_lock = None;
    if roster_lock.is_none() {
        let mut lock = pool.begin().await.unwrap();
        sqlx::query(lock_statement)
            .execute(&mut *lock)
            .await
            .unwrap();
        directory_lock = Some(lock);
    }
    queue_deep_fixture(pool, &store, encryption, deep.clone(), &request).await;
    if let Some(lock) = roster_lock {
        directory_lock = Some(
            tokio::time::timeout(Duration::from_secs(15), lock)
                .await
                .expect("List did not finish before the scoped request")
                .expect("The provider did not take the roster lock"),
        );
    }
    assert_eq!(
        wait_deep_resolution(pool, deep.submission_id).await,
        ("waiting_approval".into(), None)
    );
    let parked = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let logical = store.read(deep.lease_token).await.unwrap();
            if logical.status.is_terminal() {
                break logical;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the paused attempt did not close");
    assert_eq!(parked.status, InferenceState::Interrupted);
    let parked_result = parked.attempts[0].result.as_ref().unwrap();
    assert_eq!(parked_result["metadata"]["waiting_for_authorization"], true);
    assert!(parked_result["metadata"].get("error").is_none());
    let pending = decision(pool, &deep).await;
    assert_eq!(pending.capability_name, probe.read.name());
    assert_eq!(pending.status, "pending");
    assert!(
        pending.decision_source.is_none()
            && pending.encrypted_receipt.is_none()
            && !pending.claimed
    );
    let (sealed, reply, uses): (String, Option<Uuid>, Value) = sqlx::query_as(
        "SELECT encrypted_checkpoint,response_message_id,inference_admission->'tool_calls_used'
         FROM public.deep_submissions WHERE id=$1",
    )
    .bind(deep.submission_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(reply.is_none());
    assert_eq!(uses, before_pause);
    let mut tools = public_tools(pool, &deep).await;
    assert_eq!(tools.len(), before_pause);
    if prefix {
        assert_eq!(tools[0]["name"], DirectoryRead::List.name());
        assert_eq!(tools[0]["status"], "completed");
    }
    let proposal = tools.last().unwrap();
    let public_id = Uuid::parse_str(proposal["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        proposal,
        &json!({"id":public_id,"type":"function","name":probe.read.name(),"status":"pending"})
    );
    let checkpoint = Checkpoint::read_encrypted(
        &sealed,
        encryption,
        deep.driver.code(),
        &deep.submission_id.to_string(),
    )
    .unwrap();
    assert_eq!(checkpoint.status(), "waiting_for_authorization");
    let snapshot = checkpoint.into_value();
    let saved = &snapshot["data"]["rust_pending_team_list"];
    assert_eq!(saved["request_id"], json!(pending.id));
    assert_eq!(saved["call"]["provider_id"], TOOL_USE);
    assert_eq!(saved["call"]["arguments"], probe.arguments());
    if probe.read == DirectoryRead::List {
        assert!(saved["read"].is_null());
        assert_eq!(
            saved["call"],
            json!({"provider_id":TOOL_USE,"arguments":probe.arguments()})
        );
    } else {
        assert_eq!(saved["read"], probe.read.name());
    }
    let prior_list = if prefix {
        Some(mixed::sealed_list(encryption, &deep, saved, &probe))
    } else {
        assert!(saved["list_prefix"].is_null());
        None
    };
    let tape: PendingToolSession = serde_json::from_value(saved["tape"].clone()).unwrap();
    let parked_traffic = probe.traffic();
    assert_eq!(parked_traffic.0, before_pause);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert!(!directory_read_waiting(pool, relation).await);
    assert_eq!(probe.traffic(), parked_traffic);
    let physical_before_pause = i64::try_from(before_pause).unwrap();
    assert_eq!(
        operations(pool, &deep).await,
        (1, 1, physical_before_pause, 1)
    );
    assert_eq!(decision(pool, &deep).await, pending);

    let review = format!("{web}/api/services/action-authorizations/{}", pending.id);
    let details = client
        .get(&review)
        .bearer_auth(&token)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .unwrap();
    assert_eq!(details.status(), StatusCode::OK);
    let details = details.json::<Value>().await.unwrap();
    assert_eq!(details["capability_name"], probe.read.name());
    assert_eq!(details["status"], "pending");
    assert_eq!(details["can_approve"], true);
    assert_eq!(details["can_deny"], true);
    assert_eq!(details["can_remember"], true);
    assert!(details["arguments"].is_null() && details["receipt"].is_null());
    assert!(!details.to_string().contains(PRIVATE_EMAIL));
    let action = format!("{review}/answer");
    let answer = || {
        client
            .post(&action)
            .bearer_auth(&token)
            .json(&json!({"approved":approved,"remember":remember}))
    };
    let revoking = browser_decision == BrowserDecision::RevokeListAfterApproval;
    let editing = browser_decision == BrowserDecision::RememberThenEdit;
    let cancelling = browser_decision == BrowserDecision::RememberThenCancel;
    if revoking || editing || cancelling {
        queue.stop().await.unwrap();
    }
    let response = answer().send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"accepted":true})
    );
    if remember {
        remember::assert_local_rule(pool, &room, connection, probe.read, approved).await;
    }
    if cancelling {
        remember::cancel_remembered(client, &token, &review).await;
        remember::assert_closed_without_resume(
            pool,
            &deep,
            &probe,
            queue,
            parked_traffic,
            relation,
        )
        .await;
        directory_lock.take().unwrap().rollback().await.unwrap();
        remember::assert_cancelled_detail(client, &token, &review).await;
        tools.last_mut().unwrap()["status"] = json!("rejected");
        assert_eq!(public_tools(pool, &deep).await, tools);
        remember::assert_local_rule(pool, &room, connection, probe.read, true).await;
        return;
    }
    if editing {
        remember::edit_account_and_assert_no_resume(
            pool,
            connection,
            &deep,
            &probe,
            queue,
            parked_traffic,
            relation,
        )
        .await;
        directory_lock.take().unwrap().rollback().await.unwrap();
        assert_eq!(
            answer().send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(probe.traffic(), parked_traffic);
        return;
    }
    if revoking {
        mixed::revoke_list(pool, connection).await;
        queue.start();
        mixed::assert_revoked(pool, &deep, &probe, parked_traffic).await;
        tools.last_mut().unwrap()["status"] = json!("rejected");
        assert_eq!(public_tools(pool, &deep).await, tools);
        directory_lock.take().unwrap().rollback().await.unwrap();
        assert!(
            answer()
                .timeout(Duration::from_secs(8))
                .send()
                .await
                .unwrap()
                .status()
                .is_client_error()
        );
        assert_eq!(probe.traffic(), parked_traffic);
        assert_eq!(
            operations(pool, &deep).await,
            (1, 1, physical_before_pause, 1)
        );
        return;
    }
    if approved {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !directory_read_waiting(pool, relation).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the approved directory read did not reach PostgreSQL");
        assert_eq!(probe.traffic(), parked_traffic);
        let blocked = decision(pool, &deep).await;
        assert_eq!(blocked.status, "approved");
        assert!(blocked.encrypted_receipt.is_none());
        directory_lock.take().unwrap().rollback().await.unwrap();
    }

    let (linked, content, history) = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (state, reason, linked, content, history): (String, Option<String>, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
                "SELECT d.state,(SELECT e.payload->>'code' FROM public.deep_events e
                         WHERE e.submission_id=d.id AND e.kind='failure' ORDER BY e.sequence DESC LIMIT 1),
                         m.reply_to,m.text,s.native_history
                 FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
                 LEFT JOIN public.messenger_messages m ON m.id=d.response_message_id WHERE d.id=$1")
                .bind(deep.submission_id).fetch_one(pool).await.unwrap();
            if state == "completed" {
                break (linked.unwrap(), content.unwrap(), history);
            }
            assert!(matches!(state.as_str(), "waiting_approval" | "running"), "Deep ended as {state}: {reason:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("the same Deep submission did not finish its resumed turn");
    assert_eq!(linked, anchor.to_string());
    assert_eq!(content, ANSWER);
    let finalized = decision(pool, &deep).await;
    assert_eq!(finalized.decision_source.as_deref(), Some("human"));
    let receipt_content = if approved {
        assert_eq!(finalized.status, "completed");
        assert!(finalized.claimed);
        let receipt: Value = serde_json::from_str(
            &encryption
                .decrypt(finalized.encrypted_receipt.as_deref().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["request_id"], json!(pending.id));
        let content = receipt["content"].as_str().unwrap();
        let page: Value = serde_json::from_str(content).unwrap();
        assert_eq!(page["count"], 1);
        match probe.read {
            DirectoryRead::List => {
                assert!(receipt["members_v1"].is_null());
                assert!(page["next_offset"].is_null());
                assert_eq!(page["items"][0]["id"], probe.team_id);
                assert_eq!(
                    page["items"][0]["name"],
                    format!("Équipe synthétique {}", probe.search)
                );
            }
            DirectoryRead::Members => {
                assert_eq!(receipt["members_v1"], "page");
                assert_eq!(page["team"]["id"], probe.team_id);
                assert_eq!(page["limit"], 1);
                assert_eq!(page["next_offset"], 1);
                assert_eq!(page["has_more"], true);
                assert_eq!(
                    page["items"],
                    json!([{"kind":"user","id":probe.first_member_id.unwrap(),"agent_id":null,
                    "name":FIRST_MEMBER,"code":null,"job_title":null,"resource_uri":null}])
                );
                assert!(!content.contains(PRIVATE_EMAIL));
            }
            DirectoryRead::Agents => {
                assert_eq!(page["items"][0]["id"], room.agent_id);
                assert_eq!(
                    page["items"][0]["resource_uri"],
                    format!("galaris://agent/{}", room.agent_id)
                );
                assert!(page["items"][0].get("email").is_none());
            }
        }
        content.to_owned()
    } else {
        assert_eq!(finalized.status, "denied");
        assert!(!finalized.claimed && finalized.encrypted_receipt.is_none());
        DENIED.to_owned()
    };
    let history_session = history.map(|sealed| {
        claude_history::History::read(
            encryption,
            &sealed,
            deep.session_id,
            room.agent_id,
            room.requester,
        )
        .unwrap()
        .tape
        .id
    });
    assert_continuation(
        &probe,
        tape.id(),
        history_session,
        approved,
        &receipt_content,
        prior_list.as_deref(),
    );
    let expected_operations = (1, 2, physical_before_pause + 1, 1);
    assert_eq!(operations(pool, &deep).await, expected_operations);
    tools.last_mut().unwrap()["status"] = json!(if approved { "completed" } else { "rejected" });
    assert_eq!(public_tools(pool, &deep).await, tools);
    let final_traffic = probe.traffic();
    assert_eq!(final_traffic.0, before_pause + 1);
    assert_eq!(tool_uses(pool, &deep).await, before_pause);
    assert!(!directory_read_waiting(pool, relation).await);
    if let Some(lock) = directory_lock {
        lock.rollback().await.unwrap();
    }

    assert_eq!(
        answer()
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(probe.traffic(), final_traffic);
    assert_eq!(operations(pool, &deep).await, expected_operations);
    assert_eq!(decision(pool, &deep).await, finalized);
    assert_eq!(public_tools(pool, &deep).await, tools);
    assert_eq!(tool_uses(pool, &deep).await, before_pause);
    if remember {
        remember::assert_decision(client, &token, &review, approved).await;
        assert_eq!(
            client
                .post(format!("{review}/cancel"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(decision(pool, &deep).await, finalized);
    }
    if probe.read == DirectoryRead::List && !remember {
        next_turn::qualify(pool, &store, encryption, &room, &deep, &probe, &finalized).await;
    }
}

fn assert_continuation(
    probe: &ProviderProbe,
    sdk_session: Uuid,
    history_session: Option<Uuid>,
    approved: bool,
    expected: &str,
    prior_list: Option<&str>,
) {
    let generation = probe.generation.lock().unwrap();
    let before_pause = probe.setup_generations();
    assert_eq!(generation.len(), before_pause + 1);
    let tools = generation[0]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), before_pause);
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == probe.read.wire_name())
        .unwrap();
    assert_eq!(tool["input_schema"], probe.read.schema());
    let continuation = &generation[before_pause];
    if let Some(list_receipt) = prior_list {
        let list = tools
            .iter()
            .find(|tool| tool["name"] == DirectoryRead::List.wire_name())
            .unwrap();
        assert_eq!(list["input_schema"], DirectoryRead::List.schema());
        mixed::assert_list_pair(continuation, probe, list_receipt);
    }
    assert!(continuation["tools"].is_null() || continuation["tools"] == json!([]));
    let messages = continuation["messages"].as_array().unwrap();
    assert!(messages.iter().any(|message| message["role"] == "user"
        && message["content"].to_string().contains(&probe.prompt())));
    let paired = messages
        .windows(2)
        .find_map(|pair| {
            let [assistant, user] = pair else { return None };
            if assistant["role"] != "assistant" || user["role"] != "user" {
                return None;
            }
            let tool = assistant["content"].as_array()?.iter().find(|block| {
                block["type"] == "tool_use"
                    && block["id"] == TOOL_USE
                    && block["name"] == probe.read.wire_name()
            })?;
            let result = user["content"]
                .as_array()?
                .iter()
                .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == TOOL_USE)?;
            Some((tool, result))
        })
        .expect("provider did not receive the exact paired decision in its earlier dialogue");
    assert_eq!(paired.0["input"], probe.arguments());
    assert_eq!(paired.1["is_error"].as_bool().unwrap_or(false), !approved);
    let output = paired.1["content"]
        .as_str()
        .or_else(|| paired.1["content"][0]["text"].as_str());
    assert_eq!(output, Some(expected));
    if let Some(retained) = history_session {
        assert_eq!(retained, sdk_session);
    } else {
        // A once-only decision can leave regular retained history unavailable.
        // The SDK's upstream marker still identifies the same session.
        assert!(
            continuation["metadata"]
                .to_string()
                .contains(&sdk_session.to_string()),
            "the resumed provider request has a different SDK session marker"
        );
    }
}
