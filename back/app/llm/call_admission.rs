//! Own the physical call admission transaction, from capacity to the request journal.

use std::io::{BufRead, Read, Write};

use galaris_database::{Connection, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope};
use crate::inference_lifecycle::{Failure, Owner, owned};
use crate::subscription_admission::{Subscription, SubscriptionAuthority};

type Tx<'a> = Transaction<'a, Postgres>;
type DbResult<T> = Result<T, galaris_database::Error>;

#[derive(Deserialize)]
struct Start {
    database: Settings,
    checkpoint_key: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    size: usize,
}

#[derive(Deserialize)]
struct Request {
    call_id: String,
    provider_id: i32,
    priority: i32,
    owner: Option<Owner>,
    authenticated_user: Option<i32>,
    source_kind: Option<String>,
    source_ref: Option<String>,
    call: Value,
    capture_request: Option<Value>,
    task_scope: Option<TaskScope>,
    conversation_scope: Option<ConversationScope>,
    subscription: Option<SubscriptionAuthority>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TaskScope {
    Embedded {
        model_id: i32,
        model_code: String,
        reasoning_effort: Option<String>,
        executor_profile_effort: Option<String>,
        request_limit: i64,
    },
    Internal,
}

pub enum TaskBinding<'a> {
    Embedded {
        model_id: i32,
        model_code: &'a str,
        reasoning_effort: Option<&'a str>,
        executor_profile_effort: Option<&'a str>,
    },
    Internal,
}

pub struct TaskCall<'a> {
    pub task_id: &'a str,
    pub attempt_id: &'a str,
    pub agent_id: i32,
    pub run_id: &'a str,
    pub purpose: &'a str,
    pub model_loop: bool,
    pub binding: TaskBinding<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskDenial {
    Inactive,
    MissingRun,
    WrongRun,
    WrongModel,
    WrongDriver,
    Incomplete,
    WaitingChildren,
    ConsoleReceipt,
    ToolAuthorization,
}

/// Task owns attempt policy while LLM owns the atomic provider transaction.
pub trait TaskAuthorizer {
    fn authorize(
        tx: &mut Transaction<'_, Postgres>,
        call: TaskCall<'_>,
    ) -> impl Future<Output = DbResult<Result<Option<i32>, TaskDenial>>>;
}

fn task_call<'a>(call: &'a Value, scope: &'a TaskScope) -> Option<TaskCall<'a>> {
    let binding = match scope {
        TaskScope::Embedded {
            model_id,
            model_code,
            reasoning_effort,
            executor_profile_effort,
            ..
        } => TaskBinding::Embedded {
            model_id: *model_id,
            model_code,
            reasoning_effort: reasoning_effort.as_deref(),
            executor_profile_effort: executor_profile_effort.as_deref(),
        },
        TaskScope::Internal => TaskBinding::Internal,
    };
    let purpose = call["purpose"].as_str().unwrap_or_default();
    Some(TaskCall {
        task_id: call["task_id"].as_str()?,
        attempt_id: call["task_attempt_id"].as_str()?,
        agent_id: i32::try_from(call["agent_id"].as_i64()?).ok()?,
        run_id: call["agent_run_id"].as_str()?,
        purpose,
        model_loop: purpose == "agent.exec",
        binding,
    })
}

async fn request_limit_reached(
    tx: &mut Tx<'_>,
    call: &Value,
    purpose: &str,
    round_scoped: bool,
    request_limit: i64,
) -> DbResult<bool> {
    let run = call["agent_run_id"].as_str();
    query("SELECT pg_advisory_xact_lock(hashtextextended('app.llm.embedded:' || $1, 0))")
        .bind(run)
        .execute(&mut **tx)
        .await?;
    let count: i64 = query_scalar(
        "SELECT count(*) FROM public.llm_calls
         WHERE agent_run_id = $1::text::uuid AND task_id IS NOT DISTINCT FROM $2::text::uuid
           AND agent_id = $3 AND deep_session_id IS NOT DISTINCT FROM $4::text::uuid AND purpose = $5
           AND (NOT $6 OR conversation_round_id = $7::text::uuid)",
    )
    .bind(run)
    .bind(call["task_id"].as_str())
    .bind(
        call["agent_id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok()),
    )
    .bind(call["deep_session_id"].as_str())
    .bind(purpose)
    .bind(round_scoped)
    .bind(call["conversation_round_id"].as_str())
    .fetch_one(&mut **tx)
    .await?;
    Ok(count >= request_limit)
}

const ATTRIBUTION: &str = concat!(
    r#"WITH selected_calls AS (
    SELECT c.id, c.task_id, c.conversation_round_id, c.process_run_id, c.deep_session_id,
        c.media_generation_id, $2::text::uuid AS inference_attempt_id,
        c.requester_user_id, $3::integer AS authenticated_user, c.correlation_ref,
        $4::text AS source_kind, $5::text AS source_ref
    FROM jsonb_populate_record(NULL::public.llm_calls, $1) AS c
)
"#,
    include_str!("call_attribution.sql"),
    "SELECT user_id FROM attributed"
);

pub(crate) fn has_capacity(
    limit: i64,
    priority: i32,
    total: i64,
    background: i64,
    same: i64,
) -> bool {
    if limit == 0 {
        return true;
    }
    if total >= limit {
        return false;
    }
    if limit == 1 {
        return true;
    }
    if priority == 2 {
        return background < (limit - 2).max(1);
    }
    limit == 2 || same + background < limit - 1
}

enum Budget {
    Allowed(String),
    Rejected(Value),
}

async fn admit_budget(tx: &mut Tx<'_>, user: Option<i32>, call: &Value) -> DbResult<Budget> {
    let Some(user) = user else {
        if query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM public.conversation_round_messages r
                JOIN public.messenger_messages m ON m.id = r.message_id AND m.deleted_at IS NULL
                JOIN public.llm_user_budgets b ON b.user_id = m.requester_user_id
                WHERE r.round_id = $1::text::uuid AND r.role = 'input'
                  AND coalesce(b.session_limit, b.weekly_limit, b.monthly_limit) IS NOT NULL)",
        )
        .bind(call["conversation_round_id"].as_str())
        .fetch_one(&mut **tx)
        .await?
        {
            return Ok(Budget::Rejected(json!({"state": "shared_round"})));
        }
        let now = query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'")
            .fetch_one(&mut **tx)
            .await?;
        return Ok(Budget::Allowed(now));
    };

    // The operator's policy/credit writes and both admission paths serialize
    // on this same advisory lock. Never read balances before taking it.
    query("SELECT pg_advisory_xact_lock(119618005, $1)")
        .bind(user)
        .execute(&mut **tx)
        .await?;
    query("INSERT INTO public.llm_user_budgets (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
        .bind(user)
        .execute(&mut **tx)
        .await?;
    let policy = query(
        "SELECT coalesce(session_limit, weekly_limit, monthly_limit) IS NOT NULL AS capped,
                to_jsonb(clock_timestamp()) #>> '{}' AS now
         FROM public.llm_user_budgets WHERE user_id = $1",
    )
    .bind(user)
    .fetch_one(&mut **tx)
    .await?;
    let now: String = policy.try_get("now")?;
    if policy.try_get::<bool, _>("capped")? {
        let busy = query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM public.llm_calls WHERE user_id = $1 AND status = 'running')",
        )
        .bind(user)
        .fetch_one(&mut **tx)
        .await?;
        if busy {
            return Ok(Budget::Rejected(json!({"state": "budget_busy"})));
        }
        let exhausted: Value = query_scalar(include_str!("call_budget.sql"))
            .bind(user)
            .bind(&now)
            .fetch_one(&mut **tx)
            .await?;
        if exhausted
            .as_array()
            .is_some_and(|windows| !windows.is_empty())
        {
            return Ok(Budget::Rejected(
                json!({"state": "budget_exhausted", "windows": exhausted}),
            ));
        }
    }

    query(
        "UPDATE public.llm_user_budgets SET session_started_at = $2::text::timestamptz
         WHERE user_id = $1 AND (session_started_at IS NULL OR session_started_at > $2::text::timestamptz
           OR session_started_at + interval '5 hours' <= $2::text::timestamptz)",
    )
    .bind(user)
    .bind(&now)
    .execute(&mut **tx)
    .await?;
    Ok(Budget::Allowed(now))
}

async fn provider_capacity(
    tx: &mut Tx<'_>,
    request: &Request,
) -> DbResult<Result<PgRow, Value>> {
    let provider = query(
        "SELECT catalog_code, subscription_acknowledged, user_id, coalesce(max_concurrent_calls,
            CASE WHEN provider_type = 'ollama' OR catalog_code IS NULL THEN 1 ELSE 10 END) AS capacity
         FROM public.llm_providers WHERE id = $1 AND is_active AND deleted_at IS NULL
         FOR NO KEY UPDATE",
    )
    .bind(request.provider_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(provider) = provider else {
        return Ok(Err(json!({"state": "provider_unavailable"})));
    };
    let matches_model = query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.llms
         WHERE id = $1 AND llm_provider_id = $2 AND deleted_at IS NULL)",
    )
    .bind(
        request.call["llm_id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok()),
    )
    .bind(request.provider_id)
    .fetch_one(&mut **tx)
    .await?;
    if !matches_model {
        return Ok(Err(json!({"state": "provider_unavailable"})));
    }
    let personal = provider.try_get::<Option<&str>, _>("catalog_code")? == Some("openai-codex");
    // A protocol 42 client does not supply the trusted subscription authority.
    if personal && request.subscription.is_none() {
        return Ok(Err(json!({"state": "subscription_policy"})));
    }
    let limit = i64::from(provider.try_get::<i32, _>("capacity")?);
    if limit != 0 {
        let counts = query(
            "SELECT count(*) AS total, count(*) FILTER (WHERE priority = 2) AS background,
                count(*) FILTER (WHERE priority = $2) AS same
             FROM public.llm_provider_permits WHERE provider_id = $1",
        )
        .bind(request.provider_id)
        .bind(request.priority)
        .fetch_one(&mut **tx)
        .await?;
        if !has_capacity(
            limit,
            request.priority,
            counts.try_get("total")?,
            counts.try_get("background")?,
            counts.try_get("same")?,
        ) {
            return Ok(Err(json!({"state": "saturated"})));
        }
    }
    Ok(Ok(provider))
}

async fn reserve<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    mut request: Request,
    checkpoints: Option<&C::CheckpointReader>,
    access: &mut impl FnMut(&Value) -> DbResult<bool>,
) -> DbResult<Value> {
    let provider = match provider_capacity(tx, &request).await? {
        Ok(provider) => provider,
        Err(denial) => return Ok(denial),
    };

    if let Some(scope) = &request.task_scope {
        let Some(call) = task_call(&request.call, scope) else {
            return Ok(json!({"state": "task_denied", "reason": TaskDenial::Incomplete}));
        };
        match A::authorize(tx, call).await? {
            Ok(requester) => request.call["requester_user_id"] = json!(requester),
            Err(reason) => return Ok(json!({"state": "task_denied", "reason": reason})),
        }
    }

    if let Some(scope) = &request.conversation_scope {
        let Some(call) = scope.bind(&request.call) else {
            return Ok(json!({"state": "conversation_denied", "reason": "incomplete"}));
        };
        let checked = match C::inspect(tx, call, false).await? {
            Ok(proof) => proof,
            Err(reason) => return Ok(json!({"state": "conversation_denied", "reason": reason})),
        };
        let catalog = scope.contact_catalog.as_ref();
        let first = if let Some(catalog) = catalog {
            C::native_access(tx, call, &checked, catalog, checkpoints).await?
        } else {
            None
        };
        if first == Some(false) {
            return Ok(json!({"state": "conversation_denied", "reason": "round_contact"}));
        }
        let delegated = first.is_none();
        if delegated && !access(&checked.access)? {
            return Ok(json!({"state": "conversation_access_denied"}));
        }
        // The ACL bridge may need the filesystem or another PostgreSQL session.
        // Take conversation locks only after it replies and reject stale grants.
        match C::inspect(tx, call, true).await? {
            Ok(current) if current == checked => {
                if let Some(catalog) = catalog {
                    match C::native_access(tx, call, &current, catalog, checkpoints).await? {
                        Some(false) => {
                            return Ok(
                                json!({"state": "conversation_denied", "reason": "round_contact"}),
                            );
                        }
                        None if !delegated => {
                            return Ok(
                                json!({"state": "conversation_denied", "reason": "changed"}),
                            );
                        }
                        _ => {}
                    }
                }
                if let Some(record) = current
                    .checkpoint
                    .as_deref()
                    .filter(|record| !record.is_empty())
                {
                    let Some(reader) = checkpoints else {
                        return Ok(
                            json!({"state": "conversation_denied", "reason": "checkpoint_key_missing"}),
                        );
                    };
                    match C::waits_for_authorization(reader, record) {
                        Ok(true) => {
                            return Ok(json!({"state": "conversation_waiting_authorization"}));
                        }
                        Ok(false) => {}
                        Err(_) => {
                            return Ok(
                                json!({"state": "conversation_denied", "reason": "checkpoint_invalid"}),
                            );
                        }
                    }
                }
                request.call["requester_user_id"] = json!(current.requester);
            }
            Ok(_) => return Ok(json!({"state": "conversation_denied", "reason": "changed"})),
            Err(reason) => return Ok(json!({"state": "conversation_denied", "reason": reason})),
        }
    }

    if provider.try_get::<Option<&str>, _>("catalog_code")? == Some("openai-codex")
        && let Some(authority) = &request.subscription
    {
        let subscription = Subscription {
            acknowledged: provider.try_get("subscription_acknowledged")?,
            owner: provider.try_get("user_id")?,
            authenticated_user: request.authenticated_user,
            authority,
            source_kind: request.source_kind.as_deref(),
            task: request.call["task_id"].as_str(),
            round: request.call["conversation_round_id"].as_str(),
            process: request.call["process_run_id"].as_str(),
        };
        if let Some(reason) = subscription.denial(tx).await? {
            return Ok(json!({"state": "subscription_denied", "reason": reason}));
        }
    }

    if let Some(TaskScope::Embedded { request_limit, .. }) = &request.task_scope
        && request.call["purpose"] == "agent.exec"
        && request_limit_reached(tx, &request.call, "agent.exec", false, *request_limit).await?
    {
        return Ok(json!({"state": "request_limit"}));
    }

    if let Some(scope) = &request.conversation_scope
        && request.call["purpose"] == scope.purpose()
        && request_limit_reached(
            tx,
            &request.call,
            scope.purpose(),
            matches!(scope.kind, ConversationKind::Round { .. }),
            scope.effective_limit,
        )
        .await?
    {
        return Ok(json!({"state": "request_limit"}));
    }

    let attempt = if let Some(owner) = request.owner.take() {
        let id = owner.attempt_id.clone();
        match owned(tx, owner).await {
            Ok(_) => Some(id),
            Err(Failure::Database(error)) => return Err(error),
            Err(Failure::Missing) => return Ok(json!({"state": "missing_inference"})),
            Err(_) => return Ok(json!({"state": "lost_lease"})),
        }
    } else {
        None
    };

    record_reservation(tx, request, attempt).await
}

async fn record_reservation(tx: &mut Tx<'_>, request: Request, attempt: Option<String>) -> DbResult<Value> {
    let account: Option<i32> = query_scalar(ATTRIBUTION)
        .bind(&request.call)
        .bind(attempt.as_deref())
        .bind(request.authenticated_user)
        .bind(request.source_kind)
        .bind(request.source_ref)
        .fetch_optional(&mut **tx)
        .await?;
    let started = match admit_budget(tx, account, &request.call).await? {
        Budget::Allowed(started) => started,
        Budget::Rejected(outcome) => return Ok(outcome),
    };
    let created: String = query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'")
        .fetch_one(&mut **tx)
        .await?;
    let requester = request.call["requester_user_id"].clone();
    query(include_str!("call_insert.sql"))
        .bind(request.call)
        .bind(&request.call_id)
        .bind(attempt.as_deref())
        .bind(account)
        .bind(&started)
        .bind(&created)
        .bind(request.authenticated_user)
        .execute(&mut **tx)
        .await?;
    query(
        "INSERT INTO public.llm_provider_permits (call_id, provider_id, priority, expires_at)
         VALUES ($1::text::uuid, $2, $3, clock_timestamp() + interval '3 minutes')",
    )
    .bind(&request.call_id)
    .bind(request.provider_id)
    .bind(request.priority)
    .execute(&mut **tx)
    .await?;
    if let Some(request_payload) = request.capture_request {
        query(
            "INSERT INTO public.llm_call_events (id, call_id, sequence, payload, created_at)
             VALUES (gen_random_uuid(), $1::text::uuid, 0, $2, clock_timestamp())",
        )
        .bind(&request.call_id)
        .bind(json!({"kind": "request", "request": request_payload}))
        .execute(&mut **tx)
        .await?;
    }
    Ok(
        json!({"state": "admitted", "started_at": started, "created_at": created,
              "user_id": account, "requester_user_id": requester}),
    )
}

struct NoTaskAuthority;

impl TaskAuthorizer for NoTaskAuthority {
    async fn authorize(_tx: &mut Tx<'_>, _call: TaskCall<'_>) -> DbResult<Result<Option<i32>, TaskDenial>> {
        Ok(Err(TaskDenial::Inactive))
    }
}

/// One tool-free round still reserves through the common scoped call ledger.
pub(crate) async fn reserve_standalone_conversation<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, call_id: String, provider_id: i32, scope: ConversationScope, call: Value,
) -> DbResult<Value> {
    let priority = if scope.purpose() == "conversation.audio" { 0 } else { 1 };
    reserve::<NoTaskAuthority, C>(
        tx,
        Request {
            call_id, provider_id, priority, owner: None, authenticated_user: None,
            source_kind: None, source_ref: None, call, capture_request: None,
            task_scope: None, conversation_scope: Some(scope), subscription: None,
        },
        None,
        &mut |_| Ok(false),
    ).await
}

/// A checked human dictation has no Task, round or personal OAuth authority.
/// It still reserves the same background capacity, budget, call and permit.
pub(crate) async fn reserve_standalone_transcription(
    tx: &mut Tx<'_>, call_id: String, provider_id: i32, user: i32, call: Value,
) -> DbResult<Value> {
    let request = Request {
        call_id,
        provider_id,
        priority: 2,
        owner: None,
        authenticated_user: Some(user),
        source_kind: None,
        source_ref: None,
        call,
        capture_request: None,
        task_scope: None,
        conversation_scope: None,
        subscription: None,
    };
    match provider_capacity(tx, &request).await? {
        Ok(_) => record_reservation(tx, request, None).await,
        Err(denial) => Ok(denial),
    }
}

/// Dialogue STT precedes Conversation round creation. The exact already
/// active VoiceSession supplies both authority and billing provenance.
pub(crate) async fn reserve_standalone_voice_transcription(
    tx: &mut Tx<'_>, call_id: String, provider_id: i32, user: i32, agent: i32,
    session: &str, room: &str, call: Value,
) -> DbResult<Value> {
    let request = Request {
        call_id, provider_id, priority: 0, owner: None, authenticated_user: None,
        source_kind: Some("voice_session".into()), source_ref: Some(session.into()),
        call, capture_request: None, task_scope: None, conversation_scope: None, subscription: None,
    };
    if let Err(denial) = provider_capacity(tx, &request).await? {
        return Ok(denial);
    }
    let bound: Option<bool> = query_scalar(
        "SELECT true FROM public.voice_sessions s JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
           JOIN public.connections c ON c.id=r.connection_id
          WHERE s.id=$1::text::uuid AND s.messenger_room_id=$2::text::uuid AND s.requester_user_id=$3
            AND c.agent_id=$4 AND c.active AND s.status='ACTIVE' AND s.deleted_at IS NULL
            AND r.deleted_at IS NULL FOR SHARE OF s,r,c",
    ).bind(session).bind(room).bind(user).bind(agent).fetch_optional(&mut **tx).await?;
    if bound != Some(true) {
        return Ok(json!({"state":"lost_lease"}));
    }
    record_reservation(tx, request, None).await
}

/// A checked external human gateway uses background capacity and owns an
/// exact inference attempt. Neither the input nor a token supplies lineage.
pub(crate) async fn reserve_standalone_responses_gateway(
    tx: &mut Tx<'_>, call_id: String, provider_id: i32, user: i32, owner: Owner,
    call: Value, capture_request: Value,
) -> DbResult<Value> {
    let request = Request {
        call_id, provider_id, priority: 2, owner: None, authenticated_user: Some(user),
        source_kind: None, source_ref: None, call, capture_request: Some(capture_request),
        task_scope: None, conversation_scope: None, subscription: None,
    };
    match provider_capacity(tx, &request).await? {
        Ok(_) => {
            let attempt = owner.attempt_id.clone();
            match owned(tx, owner).await {
                Ok(_) => record_reservation(tx, request, Some(attempt)).await,
                Err(Failure::Database(error)) => Err(error),
                Err(_) => Ok(json!({"state":"lost_lease"})),
            }
        }
        Err(denial) => Ok(denial),
    }
}

/// Reserve a Dream Topic slot after its owner has locked the source receipt
/// and approved the canonical inbound message. Attribute and charge the
/// message's requesting account, not the Agent or a fabricated round.
pub(crate) async fn reserve_standalone_topic_creation(
    tx: &mut Tx<'_>, call_id: String, provider_id: i32, message: &str, call: Value,
) -> DbResult<Value> {
    let request = Request {
        call_id, provider_id, priority: 2, owner: None, authenticated_user: None,
        source_kind: Some("message".into()), source_ref: Some(message.into()), call, capture_request: None,
        task_scope: None, conversation_scope: None, subscription: None,
    };
    match provider_capacity(tx, &request).await? {
        Ok(_) => record_reservation(tx, request, None).await,
        Err(denial) => Ok(denial),
    }
}

fn access_exchange(
    input: &mut impl BufRead,
    output: &mut impl Write,
    proof: &Value,
) -> DbResult<bool> {
    let wire = |message: &'static str| galaris_database::Error::Protocol(message.into());
    let raw =
        serde_json::to_vec(proof).map_err(|_| wire("could not encode conversation evidence"))?;
    send(
        output,
        json!({"kind": "conversation_access", "size": raw.len()}),
    )
    .map_err(wire)?;
    output
        .write_all(&raw)
        .and_then(|()| output.flush())
        .map_err(|_| wire("could not return conversation evidence"))?;
    receive(input).map_err(wire)?["allowed"]
        .as_bool()
        .ok_or_else(|| wire("invalid conversation access decision"))
}

/// A preselected native Task's one tool-free execution slot. It still enters
/// through the same provider capacity, Task authority and user budget writer.
pub(crate) async fn reserve_standalone_task<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    call_id: String,
    provider_id: i32,
    model_id: i32,
    model_code: String,
    reasoning_effort: Option<String>,
    call: Value,
) -> DbResult<Value> {
    reserve::<A, C>(
        tx,
        Request {
            call_id,
            provider_id,
            priority: 2,
            owner: None,
            authenticated_user: None,
            source_kind: None,
            source_ref: None,
            call,
            capture_request: None,
            task_scope: Some(TaskScope::Embedded {
                model_id,
                model_code,
                reasoning_effort,
                executor_profile_effort: Some("standard".into()),
                request_limit: 1,
            }),
            conversation_scope: None,
            subscription: None,
        },
        None,
        &mut |_| Ok(false),
    )
    .await
}

pub fn run<A: TaskAuthorizer, C: ConversationAuthorizer>(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), String> {
    let mut start: Start =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid admission configuration")?;
    let checkpoints = if let Some(key) = start.checkpoint_key.take() {
        let reader = C::checkpoint_reader(&key).ok_or("invalid conversation checkpoint key")?;
        Some(reader)
    } else {
        None
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start physical call admission")?;
    let mut connection =
        match runtime.block_on(start.database.connect_for_write("galaris-call-admission")) {
            Ok(connection) => connection,
            Err(message) => {
                send(output, json!({"kind": "error", "message": message}))?;
                return Ok(());
            }
        };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read call admission")?
        .is_empty()
    {
        let header: Header =
            serde_json::from_value(receive(input)?).map_err(|_| "invalid admission header")?;
        let mut raw = Vec::new();
        Read::take(&mut *input, header.size as u64)
            .read_to_end(&mut raw)
            .map_err(|_| "could not read admission attachment")?;
        if raw.len() != header.size {
            return Err("truncated admission attachment".into());
        }
        let request: Request =
            serde_json::from_slice(&raw).map_err(|_| "invalid admission attachment")?;
        let result = runtime.block_on(async {
            let mut tx = connection.begin().await?;
            let reply = reserve::<A, C>(&mut tx, request, checkpoints.as_ref(), &mut |proof| {
                access_exchange(input, output, proof)
            })
            .await?;
            if reply["state"] == "admitted" {
                tx.commit().await?;
            } else {
                tx.rollback().await?;
            }
            Ok(reply)
        });
        match result {
            Ok(reply) => send(output, json!({"kind": "settled", "outcome": reply}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind": "error", "message": start.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::has_capacity;

    #[test]
    fn protects_dialogue_and_retains_one_background_slot_on_small_providers() {
        assert!(has_capacity(0, 2, 100, 100, 100));
        assert!(has_capacity(1, 2, 0, 0, 0));
        assert!(!has_capacity(1, 0, 1, 0, 1));
        assert!(!has_capacity(2, 2, 1, 1, 1));
        assert!(has_capacity(2, 1, 1, 1, 0));
        assert!(!has_capacity(4, 2, 2, 2, 2));
        assert!(!has_capacity(4, 0, 3, 2, 1));
        assert!(has_capacity(4, 1, 3, 2, 0));
    }
}
