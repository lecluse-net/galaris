//! Commit conversation admission and tool debits against the current owner.

use std::io::{BufRead, Write};

use galaris_database::{
    Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

type Tx<'a> = Transaction<'a, Postgres>;

const LOCK_ROUND: &str = "
    SELECT status, driver_code, voice_session_id::text AS voice,
           lease_token::text AS lease, lease_expires_at::text AS expires
    FROM public.conversation_rounds WHERE id = $1::text::uuid FOR NO KEY UPDATE";
const LOCK_ATTEMPT: &str = "
    SELECT id::text AS id, attempt_number, inference_admission
    FROM public.conversation_round_attempts
    WHERE round_id = $1::text::uuid AND lease_token = $2::text::uuid
      AND status = 'CLAIMED' AND finished_at IS NULL
    FOR NO KEY UPDATE";
const FIRST_REQUEST_LIMIT: &str = "
    SELECT inference_admission FROM public.conversation_round_attempts
    WHERE round_id = $1::text::uuid AND attempt_number < $2
      AND jsonb_typeof(inference_admission->'request_limit') = 'number'
    ORDER BY attempt_number LIMIT 1";
const LAST_TOOL_BUDGET: &str = "
    SELECT inference_admission FROM public.conversation_round_attempts
    WHERE round_id = $1::text::uuid AND attempt_number < $2
      AND jsonb_typeof(inference_admission->'tool_call_limit') = 'number'
    ORDER BY attempt_number DESC LIMIT 1";
const SAVE_ROUND: &str = "
    UPDATE public.conversation_round_attempts a SET inference_admission = $3
    FROM public.conversation_rounds r
    WHERE a.id = $1::text::uuid AND a.round_id = r.id
      AND a.status = 'CLAIMED' AND a.finished_at IS NULL
      AND a.lease_token = r.lease_token AND r.lease_token = $2::text::uuid
      AND r.status = 'RUNNING' AND r.lease_expires_at > clock_timestamp()
    RETURNING true";
const LOCK_SUBMISSION: &str = "
    SELECT inference_admission, lease_until::text AS expires
    FROM public.deep_submissions
    WHERE id = $1::text::uuid AND session_id = $2::text::uuid AND lease_token = $3::text::uuid
      AND state = 'running' AND NOT stop_requested
    FOR NO KEY UPDATE";
const LOCK_SESSION: &str = "
    SELECT room_id::text AS room, requester_user_id, driver_code, target, workspace_bound,
           workspace_id::text AS workspace
    FROM public.deep_sessions
    WHERE id = $1::text::uuid AND agent_id = $2 AND closed_at IS NULL
    FOR SHARE";
const SAVE_DEEP: &str = "
    UPDATE public.deep_submissions SET inference_admission = $3
    WHERE id = $1::text::uuid AND lease_token = $2::text::uuid
      AND lease_until > clock_timestamp() AND state = 'running' AND NOT stop_requested
    RETURNING true";

#[derive(Deserialize)]
struct Startup {
    database: Settings,
}

#[derive(Deserialize)]
struct Request {
    run: String,
    lease: String,
    source: Source,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Source {
    Round {
        driver: String,
        voice: Option<String>,
    },
    Deep {
        session: String,
        agent: i32,
    },
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Admit {
        model: Model,
        request_limit: u64,
        tool_call_limit: u64,
    },
    Reserve {
        attempt: String,
        previously_recorded: u64,
    },
}

#[derive(Deserialize)]
struct Model {
    id: i32,
    code: String,
    reasoning_effort: Option<String>,
}

impl Model {
    fn snapshot(&self) -> Value {
        json!({"model_id":self.id,"model_code":self.code,"reasoning_effort":self.reasoning_effort})
    }

    fn valid(&self) -> bool {
        self.id > 0 && !self.code.is_empty()
    }
}

fn limit(state: &Value, key: &str) -> Option<u64> {
    state[key].as_u64().filter(|limit| *limit > 0)
}

fn used(state: &Value) -> u64 {
    state["tool_calls_used"].as_u64().unwrap_or_default()
}

fn debit(mut state: Value, previously_recorded: u64) -> Result<Option<Value>, &'static str> {
    let budget = limit(&state, "tool_call_limit").ok_or("budget")?;
    let spent = used(&state).max(previously_recorded);
    if spent >= budget {
        return Ok(None);
    }
    state["tool_calls_used"] = json!(spent + 1);
    Ok(Some(state))
}

fn denied(reason: &str) -> Value {
    json!({"state":"denied","reason":reason})
}

/// Native response-only binds the same attempt, but cannot debit any tools.
pub(crate) async fn bind_plain_round(
    tx: &mut Tx<'_>, round: &str, lease: &str, model_id: i32, model_code: &str,
) -> Result<Option<String>, Error> {
    bind_standalone_round(tx, round, lease, model_id, model_code, 1, 0, 0).await
}

pub(crate) async fn bind_voice_failover_round(
    tx: &mut Tx<'_>, round: &str, lease: &str, model_id: i32, model_code: &str, requests: u64,
) -> Result<Option<String>, Error> {
    if !matches!(requests, 1 | 2) { return Ok(None); }
    bind_standalone_round(tx, round, lease, model_id, model_code, requests, 0, 0).await
}

pub(crate) async fn bind_read_round(
    tx: &mut Tx<'_>, round: &str, lease: &str, model_id: i32, model_code: &str, received: bool,
) -> Result<Option<String>, Error> {
    bind_standalone_round(tx, round, lease, model_id, model_code, 2, 1, u64::from(received)).await
}

pub(crate) async fn bind_serial_read_round(
    tx: &mut Tx<'_>, round: &str, lease: &str, model_id: i32, model_code: &str, received: u64,
) -> Result<Option<String>, Error> {
    if received > 2 { return Ok(None); }
    bind_standalone_round(tx, round, lease, model_id, model_code, 3, 2, received).await
}

pub(crate) async fn bind_task_proposal_round(
    tx: &mut Tx<'_>, round: &str, lease: &str, model_id: i32, model_code: &str,
) -> Result<Option<String>, Error> {
    bind_standalone_round(tx, round, lease, model_id, model_code, 1, 1, 0).await
}

async fn bind_standalone_round(
    tx: &mut Tx<'_>, round: &str, lease: &str, model_id: i32, model_code: &str,
    requests: u64, tools: u64, spent: u64,
) -> Result<Option<String>, Error> {
    let attempt = query(LOCK_ATTEMPT).bind(round).bind(lease).fetch_optional(&mut **tx).await?;
    let Some(attempt) = attempt else { return Ok(None); };
    if attempt.try_get::<Option<Value>, _>("inference_admission")?.is_some() { return Ok(None); }
    let id: String = attempt.try_get("id")?;
    let binding = json!({
        "model_id":model_id, "model_code":model_code, "reasoning_effort":null,
        "request_limit":requests, "tool_call_limit":tools, "tool_calls_used":spent,
    });
    let saved = query_scalar::<_, bool>(SAVE_ROUND).bind(&id).bind(lease).bind(binding)
        .fetch_optional(&mut **tx).await?.is_some();
    Ok(saved.then_some(id))
}

pub(crate) async fn debit_read_round(tx: &mut Tx<'_>, round: &str, lease: &str) -> Result<bool, Error> {
    debit_standalone_round(tx, round, lease, 2, 1, None).await
}

pub(crate) async fn debit_serial_read_round(tx: &mut Tx<'_>, round: &str, lease: &str, received: u64) -> Result<bool, Error> {
    debit_standalone_round(tx, round, lease, 3, 2, Some(received)).await
}

pub(crate) async fn debit_task_proposal_round(tx: &mut Tx<'_>, round: &str, lease: &str) -> Result<bool, Error> {
    debit_standalone_round(tx, round, lease, 1, 1, None).await
}

async fn debit_standalone_round(tx: &mut Tx<'_>, round: &str, lease: &str, requests: u64, tools: u64,
                               received: Option<u64>) -> Result<bool, Error> {
    let attempt = query(LOCK_ATTEMPT).bind(round).bind(lease).fetch_optional(&mut **tx).await?;
    let Some(attempt) = attempt else { return Ok(false); };
    let Some(binding) = attempt.try_get::<Option<Value>, _>("inference_admission")? else { return Ok(false); };
    if limit(&binding, "tool_call_limit") != Some(tools) || limit(&binding, "request_limit") != Some(requests)
        || received.is_some_and(|received| used(&binding) != received) {
        return Ok(false);
    }
    let Some(next) = debit(binding, 0).ok().flatten() else { return Ok(false); };
    let saved = query_scalar::<_, bool>(SAVE_ROUND).bind(attempt.try_get::<&str, _>("id")?)
        .bind(lease).bind(next).fetch_optional(&mut **tx).await?;
    Ok(saved == Some(true))
}

async fn live(tx: &mut Tx<'_>, expires: Option<&str>) -> Result<bool, Error> {
    query_scalar("SELECT coalesce($1::text::timestamptz > clock_timestamp(), false)")
        .bind(expires)
        .fetch_one(&mut **tx)
        .await
}

async fn round(
    tx: &mut Tx<'_>,
    request: &Request,
    driver: &str,
    voice: Option<&str>,
) -> Result<Value, Error> {
    let row = query(LOCK_ROUND)
        .bind(&request.run)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(denied("missing"));
    };
    let status: &str = row.try_get("status")?;
    if !matches!(status, "CLAIMED" | "RUNNING")
        || row.try_get::<Option<&str>, _>("lease")? != Some(&request.lease)
        || !live(tx, row.try_get("expires")?).await?
    {
        return Ok(denied("lost"));
    }
    if row.try_get::<&str, _>("driver_code")? != driver || status != "RUNNING" {
        return Ok(denied("driver"));
    }
    if voice.is_some() && voice != row.try_get::<Option<&str>, _>("voice")? {
        return Ok(denied("voice"));
    }
    let attempt = query(LOCK_ATTEMPT)
        .bind(&request.run)
        .bind(&request.lease)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(attempt) = attempt else {
        return Ok(denied("attempt"));
    };
    let id: &str = attempt.try_get("id")?;
    let number: i32 = attempt.try_get("attempt_number")?;
    let prior = attempt
        .try_get::<Option<Value>, _>("inference_admission")?
        .unwrap_or(Value::Null);
    let (state, response) = match &request.action {
        Action::Admit {
            model,
            request_limit,
            tool_call_limit,
        } => {
            let mut state = model.snapshot();
            if !model.valid() || *request_limit == 0 || *tool_call_limit == 0 {
                return Ok(denied("budget"));
            }
            if !prior.is_null() {
                let mut binding = prior.clone();
                if let Some(binding) = binding.as_object_mut() {
                    for field in ["request_limit", "tool_call_limit", "tool_calls_used"] {
                        binding.remove(field);
                    }
                }
                if binding != state {
                    return Ok(denied("model"));
                }
            }
            let mut requests = limit(&prior, "request_limit");
            let mut tools = limit(&prior, "tool_call_limit");
            let mut spent = used(&prior);
            if requests.is_none() && number > 1 {
                let original: Option<Value> = query_scalar(FIRST_REQUEST_LIMIT)
                    .bind(&request.run)
                    .bind(number)
                    .fetch_optional(&mut **tx)
                    .await?;
                requests = original
                    .as_ref()
                    .and_then(|state| limit(state, "request_limit"));
            }
            if tools.is_none() && number > 1 {
                let previous: Option<Value> = query_scalar(LAST_TOOL_BUDGET)
                    .bind(&request.run)
                    .bind(number)
                    .fetch_optional(&mut **tx)
                    .await?;
                if let Some(previous) = previous {
                    tools = limit(&previous, "tool_call_limit");
                    spent = spent.max(used(&previous));
                }
            }
            let requests = requests.unwrap_or(*request_limit);
            let tools = tools.unwrap_or(*tool_call_limit);
            state["request_limit"] = json!(requests);
            state["tool_call_limit"] = json!(tools);
            state["tool_calls_used"] = json!(spent);
            (
                state,
                json!({"state":"admitted","attempt":id,"request_limit":requests,"tool_call_limit":tools}),
            )
        }
        Action::Reserve {
            attempt,
            previously_recorded,
        } => {
            if id != attempt {
                return Ok(denied("lost"));
            }
            match debit(prior, *previously_recorded) {
                Ok(Some(state)) => (state, json!({"state":"reserved"})),
                Ok(None) => return Ok(json!({"state":"exhausted"})),
                Err(reason) => return Ok(denied(reason)),
            }
        }
    };
    let saved = query_scalar::<_, bool>(SAVE_ROUND)
        .bind(id)
        .bind(&request.lease)
        .bind(state)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(if saved.is_some() {
        response
    } else {
        denied("lost")
    })
}

fn confirm_access(
    input: &mut impl BufRead,
    output: &mut impl Write,
    proof: Value,
) -> Result<bool, Error> {
    send(output, proof).map_err(|message| Error::Protocol(message.into()))?;
    let reply = receive(input).map_err(|message| Error::Protocol(message.into()))?;
    if reply["kind"] != "access-proof" {
        return Err(Error::Protocol("invalid Deep access response".into()));
    }
    Ok(reply["allowed"] == true)
}

async fn deep(
    tx: &mut Tx<'_>,
    request: &Request,
    session: &str,
    agent: i32,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, Error> {
    // Take the submission lock first, as the stop and publication paths do.
    let row = query(LOCK_SUBMISSION)
        .bind(&request.run)
        .bind(session)
        .bind(&request.lease)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(denied("lost"));
    };
    let owner = query(LOCK_SESSION)
        .bind(session)
        .bind(agent)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(owner) = owner else {
        return Ok(denied("lost"));
    };
    if !live(tx, row.try_get("expires")?).await? {
        return Ok(denied("lost"));
    }
    if !confirm_access(
        input,
        output,
        json!({
            "kind":"access","room":owner.try_get::<&str, _>("room")?,"requester":owner.try_get::<i32, _>("requester_user_id")?,
            "driver":owner.try_get::<&str, _>("driver_code")?,"target":owner.try_get::<Value, _>("target")?,
            "workspace":owner.try_get::<Option<&str>, _>("workspace")?,"workspace_bound":owner.try_get::<bool, _>("workspace_bound")?,
        }),
    )? {
        return Ok(denied("access"));
    }
    let prior = row
        .try_get::<Option<Value>, _>("inference_admission")?
        .unwrap_or(Value::Null);
    let (state, response) = match &request.action {
        Action::Admit {
            model,
            request_limit,
            tool_call_limit,
        } => {
            if !model.valid() || *request_limit == 0 || *tool_call_limit == 0 {
                return Ok(denied("budget"));
            }
            let mut state = model.snapshot();
            if !prior.is_null()
                && state
                    .as_object()
                    .unwrap()
                    .iter()
                    .any(|(key, value)| prior[key] != *value)
            {
                return Ok(denied("model"));
            }
            let requests = limit(&prior, "request_limit").unwrap_or(*request_limit);
            let tools = limit(&prior, "tool_call_limit").unwrap_or(*tool_call_limit);
            state["claim"] = json!(request.lease);
            state["request_limit"] = json!(requests);
            state["tool_call_limit"] = json!(tools);
            state["tool_calls_used"] = json!(used(&prior));
            (
                state,
                json!({"state":"admitted","attempt":request.lease,"request_limit":requests,"tool_call_limit":tools}),
            )
        }
        Action::Reserve {
            attempt,
            previously_recorded,
        } => {
            if attempt != &request.lease || prior["claim"] != request.lease {
                return Ok(denied("lost"));
            }
            match debit(prior, *previously_recorded) {
                Ok(Some(state)) => (state, json!({"state":"reserved"})),
                Ok(None) => return Ok(json!({"state":"exhausted"})),
                Err(reason) => return Ok(denied(reason)),
            }
        }
    };
    let saved = query_scalar::<_, bool>(SAVE_DEEP)
        .bind(&request.run)
        .bind(&request.lease)
        .bind(state)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(if saved.is_some() {
        response
    } else {
        denied("lost")
    })
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let startup: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Conversation admission configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Conversation admission")?;
    let mut db =
        match runtime.block_on(startup.database.connect_for_write("galaris-turn-admission")) {
            Ok(db) => db,
            Err(message) => {
                send(output, json!({"kind":"error","message":message}))?;
                return Ok(());
            }
        };
    send(output, json!({"kind":"ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Conversation admission input")?
        .is_empty()
    {
        let request: Request = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid Conversation admission request")?;
        let result = runtime.block_on(async {
            let mut tx = db.begin().await?;
            let result = match &request.source {
                Source::Round { driver, voice } => {
                    round(&mut tx, &request, driver, voice.as_deref()).await
                }
                Source::Deep { session, agent } => {
                    deep(&mut tx, &request, session, *agent, input, output).await
                }
            };
            match result {
                Ok(outcome) => {
                    if matches!(outcome["state"].as_str(), Some("admitted" | "reserved")) {
                        tx.commit().await?;
                    } else {
                        tx.rollback().await?;
                    }
                    Ok(outcome)
                }
                Err(error) => {
                    let _ = tx.rollback().await;
                    Err(error)
                }
            }
        });
        match result {
            Ok(outcome) => send(output, json!({"kind":"settled","outcome":outcome}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind":"error","message":startup.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
