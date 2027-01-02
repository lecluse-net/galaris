//! Direct text Chat in Deep mode on an external OpenAI Messages assignment.
//! The canonical Messenger journal is the only source of transcript content.
//! A committed send is never retried, even after a worker crash.

use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::{sync::Arc, time::Duration};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{
    InferenceAuthority, InferenceStore, LEASE_SECONDS, deep_event, deep_stream, store_error,
};
use crate::{
    app::services::runtime_grants,
    app::{
        agent::dialogue::lock_human_dialogue_for_role, conversation::execution_port::execution::managed,
        conversation::{
            deep_text_admission as deep,
            text_admission::{self, TextRejection, Turn},
        },
        inference::contracts::{AIResult, InferenceError, PromptMessage}, conversation::execution_port::events::redacted_failure,
        harnesses::external::{self, DRIVER, Endpoint},
        messenger::{
            native_input::{self, Target, context::{self, Audience}},
            native_reply::{Reply, ReplySource, publish_reply},
        },
    },
    core::{authorize, crypto::Encryption},
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(in crate::app::conversation) async fn check(
    tx: &mut Tx<'_>,
    target: &Target,
    key: Option<&Encryption>,
) -> Result<Endpoint, TextRejection> {
    external::resolve(tx, target.agent_id, key)
        .await?
        .ok_or(TextRejection::Unsupported)
}

fn session_target(endpoint: &Endpoint) -> Value {
    let mut target = json!({"provider_code":DRIVER,"transport":"chat_completions","ready":true,
        "metadata":{"rust_native_text":true,"streams_ai_messages":endpoint.deep_streaming,"native_external":endpoint.target}});
    if endpoint.extensions {
        target["metadata"]["galaris_extensions"] = json!(true);
    }
    target
}

// External Deep receives the profile instructions from the agent facade,
// never the local Chat identity or the account language.
async fn instructions(tx: &mut Tx<'_>, agent: i32) -> Result<String, TextRejection> {
    let profile = crate::app::agent::lock_external_instructions(tx, agent)
        .await?
        .ok_or(TextRejection::Unsupported)?;
    Ok(format!("{}\n\nTool access: none.", profile.trim()))
}

fn digest(system: &str, history: &[PromptMessage], text: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(json!([system, history, text]).to_string())
    )
}

pub(in crate::app::conversation) async fn admit(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    turn: Turn<'_>,
    role: Option<i32>,
    key: Option<&Encryption>,
) -> Result<Uuid, TextRejection> {
    let endpoint = check(tx, target, key).await?;
    let pending = text_admission::deep_pending(tx, target.room_id).await?;
    let frozen = session_target(&endpoint);
    let active = sqlx::query_as::<_, (Uuid, bool, bool)>(
        "SELECT id,agent_id=$2 AND requester_user_id=$3
        AND NOT workspace_bound AND workspace_id IS NULL AND NOT fork_pending AS same_room,
        driver_code=$4 AND target=$5 AND native_history IS NULL
        AND inference_credential IS NULL AND control_credential IS NULL AS same_endpoint
        FROM public.deep_sessions WHERE room_id=$1 AND closed_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(target.room_id)
    .bind(target.agent_id)
    .bind(target.requester)
    .bind(DRIVER)
    .bind(&frozen)
    .fetch_optional(&mut **tx)
    .await?;
    // The room lock protects the gap between retiring an idle assignment
    // and opening its successor. A new assignment gets a fresh transcript.
    let session = match active {
        Some((_, false, _)) => return Err(TextRejection::Unsupported),
        Some((id, true, true)) => id,
        _ if pending => return Err(TextRejection::Busy),
        _ => {
            if let Some((id, _, _)) = active {
                sqlx::query(
                    "UPDATE public.deep_sessions SET closed_at=clock_timestamp() WHERE id=$1",
                )
                .bind(id)
                .execute(&mut **tx)
                .await?;
            }
            sqlx::query_scalar(
                "INSERT INTO public.deep_sessions(id,room_id,agent_id,requester_user_id,driver_code,target)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5) RETURNING id",
            )
            .bind(target.room_id)
            .bind(target.agent_id)
            .bind(target.requester)
            .bind(DRIVER)
            .bind(frozen)
            .fetch_one(&mut **tx)
            .await?
        }
    };
    if pending {
        let owned: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT FROM public.deep_submissions
             WHERE session_id=$1 AND state IN ('queued','running','steering','waiting_approval')
               AND (state NOT IN ('running','queued') OR
                    NOT COALESCE(inference_admission @> '{\"native_external\":true}',false)))",
        )
        .bind(session)
        .fetch_one(&mut **tx)
        .await?;
        if !owned
            || !crate::app::conversation::deep_control::supersede_unanswered(
                tx,
                target.room_id,
                target.requester,
                turn.message_id,
                key,
            )
            .await
            .map_err(TextRejection::Inference)?
        {
            return Err(TextRejection::Busy);
        }
    }
    let mut system = instructions(tx, target.agent_id).await?;
    let limit = deep::pair_limit(tx).await?;
    let history = deep::history(tx, target.room_id, session, deep::HistoryFormat::Attributed(Audience::External), Some(limit)).await?;
    system.push_str(&context::turn(tx, target, turn.message_id, !history.is_empty(), Audience::External).await?);
    let submission = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let prompt = text_admission::reply_prompt(turn.text, turn.reply);
    let (source, _, references) =
        native_input::lock_deep_message(tx, turn.message_id, target.room_id, target.requester)
            .await?
            .ok_or(TextRejection::Inference(InferenceError::Forbidden))?;
    let source = deep::command_argument(&source, "@deep").unwrap_or(&source);
    let base = text_admission::reply_prompt(source, turn.reply);
    let admission = json!({"native_external":true,"call_id":Uuid::new_v4(),"claim":lease,"role_id":role,
        "references":references,"journal_digest":digest(&system,&history,&base),
        "reply_id":turn.reply.map(native_input::Anchor::id),
        "history_format":3,"history_pairs":limit,"digest":digest(&system,&history,&prompt)});
    sqlx::query("INSERT INTO public.deep_submissions(id,session_id,message_id,state,last_sequence,lease_until,lease_token,inference_admission)
        VALUES($1,$2,$3,CASE WHEN $7 THEN 'queued' ELSE 'running' END,0,
            CASE WHEN NOT $7 THEN clock_timestamp()+make_interval(secs=>$4) END,
            CASE WHEN NOT $7 THEN $5::uuid END,$6)")
        .bind(submission).bind(session).bind(turn.message_id).bind(LEASE_SECONDS as f64).bind(lease).bind(&admission).bind(pending)
        .execute(&mut **tx).await?;
    crate::core::websocket::notify(tx, "deep.wake", None, Value::Null).await?;
    // The endpoint is the driver. Its own model and transport credentials
    // are never copied into the execution request.
    let payload = json!({
        "purpose":"conversation.deep", "agent_id":target.agent_id, "run_id":submission,
        "origin":{"kind":"deep","session_id":session,"submission_id":submission},
        "llm_id":null, "prompt":prompt, "history":history, "system_prompt":system,
        "output":{"kind":"text"}
    });
    let authority = InferenceAuthority {
        requester_user_id: Some(target.requester),
        source_kind: Some("conversation".into()),
        source_id: Some(format!("deep:{session}:submission:{submission}")),
        manual_driver: true,
        origin_claim: Some(json!({
            "kind":"deep", "driver":DRIVER, "agent_id":target.agent_id,
            "session_id":session, "submission_id":submission, "lease_token":lease,
            "model_id":null, "request_limit":null, "call_id":admission["call_id"],
            "role_id":role, "message_id":turn.message_id, "digest":admission["digest"]
        })),
        ..Default::default()
    };
    super::submit_profile(tx, store, lease, &payload, &authority, None)
        .await
        .map_err(TextRejection::Inference)?;
    deep::set_enabled(tx, target.room_id, true).await?;
    Ok(lease)
}

#[derive(FromRow, Clone, Copy)]
struct Job {
    id: Uuid,
    lease: Uuid,
    room: Uuid,
    user_id: i32,
    queued: bool,
}

#[derive(FromRow)]
struct Submission {
    agent: i32,
    session: Uuid,
    anchor: Uuid,
    native_session: Option<String>,
    target: Value,
    admission: Value,
    active: bool,
    stopped: bool,
}

struct Request {
    session: crate::bridge::openai_messages::DeepSession,
    call_id: Uuid,
    endpoint: Endpoint,
    system: String,
    history: Vec<PromptMessage>,
    prompt: String,
}

async fn validate(
    tx: &mut Tx<'_>,
    job: Job,
    row: &Submission,
    target: Option<Target>,
    key: Option<&Encryption>,
) -> Result<Option<Request>, TextRejection> {
    let Some(target) = target else {
        return Ok(None);
    };
    let admission = &row.admission;
    let Ok(role) = serde_json::from_value::<Option<i32>>(admission["role_id"].clone()) else {
        return Ok(None);
    };
    if !row.active
        || row.stopped
        || target.agent_id != row.agent
        || admission["claim"] != json!(job.lease)
        || !authorize::lock_any(tx, job.user_id, role, &["CHAT_SEND"]).await?
        || !lock_human_dialogue_for_role(tx, row.agent, job.user_id, role).await?
        || !native_input::channel_enabled(tx).await?
        || !native_input::target_enabled(tx, &target).await?
    {
        return Ok(None);
    }
    let Some(endpoint) = external::resolve(tx, row.agent, key).await? else {
        return Ok(None);
    };
    if row.target != session_target(&endpoint) {
        return Ok(None);
    }
    let Some((text, reply_to, references)) =
        native_input::lock_deep_message(tx, row.anchor, job.room, job.user_id).await?
    else {
        return Ok(None);
    };
    // The remote reference alone can collide between inbound and outbound
    // messages. Recheck the selected Chat UUID even outside the history window.
    let reply = match serde_json::from_value::<Option<Uuid>>(admission["reply_id"].clone()) {
        Ok(Some(id)) => {
            let Some(anchor) = native_input::resolve_reply(tx, &target, id).await? else {
                return Ok(None);
            };
            if reply_to.as_deref() != Some(anchor.remote_id()) {
                return Ok(None);
            }
            Some(anchor)
        }
        Ok(None) if reply_to.is_none() => None,
        _ => return Ok(None),
    };
    let text = deep::command_argument(&text, "@deep").unwrap_or(&text);
    let prompt = text_admission::reply_prompt(text, reply.as_ref());
    let mut system = instructions(tx, row.agent).await?;
    let format = match admission.get("history_format") {
        None => deep::HistoryFormat::Legacy,
        Some(value) if value == 3 => deep::HistoryFormat::Attributed(Audience::External),
        Some(_) => deep::HistoryFormat::Plain,
    };
    // Older v2 receipts used the entire journal. Replay the admitted window even
    // if the session preference has changed since submission.
    let limit = admission.get("history_pairs").and_then(Value::as_i64);
    let history = deep::history(tx, job.room, row.session, format, limit).await?;
    if format == deep::HistoryFormat::Attributed(Audience::External) {
        system.push_str(&context::turn(tx, &target, row.anchor, !history.is_empty(), Audience::External).await?);
    }
    let base = digest(&system, &history, &prompt);
    if let Some(recorded) = admission.get("journal_digest") {
        if *recorded != base || admission["references"] != references {
            return Ok(None);
        }
    } else if admission["digest"] != base || target.topic_id.is_some() {
        // Legacy receipts never bound a topic or a contextual prompt.
        return Ok(None);
    }
    // Older single-send admissions only persisted the submission identity.
    let call_id = match admission.get("call_id") {
        None => job.id,
        Some(value) => match serde_json::from_value(value.clone()) {
            Ok(id) => id,
            Err(_) => return Ok(None),
        },
    };
    Ok(Some(Request {
        session: crate::bridge::openai_messages::DeepSession {
            id: row.session,
            native: row.native_session.clone(),
            control: None,
            inference: None,
        },
        call_id,
        endpoint,
        system,
        history,
        prompt,
    }))
}

enum Phase {
    Start,
    Renew,
    Finish(Option<AIResult>),
}

/// A storage failure can settle the inference as failed without aborting its
/// owner's transaction. Only a completed attempt for this submission can
/// authorize publication. A historical send has no inference row.
async fn stored_reply(tx: &mut Tx<'_>, job: Job, row: &Submission) -> Result<bool, TextRejection> {
    let committed = sqlx::query_scalar::<_, bool>(
        "SELECT coalesce(i.status='completed' AND t.status='completed'
                AND t.completed_at IS NOT NULL AND t.result->'success'='true'::jsonb
                AND t.result ? 'run_file' AND i.request ? 'run_file'
                AND i.request->>'purpose'='conversation.deep' AND i.requester_user_id=$2
                AND i.authority->>'source_kind'='conversation'
                AND i.authority#>'{origin_claim,session_id}'=to_jsonb($3::uuid)
                AND i.authority#>'{origin_claim,submission_id}'=to_jsonb($4::uuid)
                AND i.authority#>'{origin_claim,message_id}'=to_jsonb($5::uuid)
                AND i.authority#>'{origin_claim,call_id}'=$6
                AND i.authority#>'{origin_claim,digest}'=$7,false)
         FROM public.llm_inferences i LEFT JOIN public.llm_inference_attempts t
           ON t.inference_id=i.id AND t.number=i.generation WHERE i.id=$1",
    )
    .bind(job.lease)
    .bind(job.user_id)
    .bind(row.session)
    .bind(job.id)
    .bind(row.anchor)
    .bind(&row.admission["call_id"])
    .bind(&row.admission["digest"])
    .fetch_optional(&mut **tx)
    .await?;
    Ok(committed.unwrap_or(true))
}

async fn transition(
    pool: &PgPool,
    job: Job,
    key: Option<&Encryption>,
    phase: Phase,
) -> Result<Option<Request>, TextRejection> {
    let mut tx = pool.begin().await?;
    let target = native_input::lock_target(&mut tx, job.room, job.user_id)
        .await
        .map_err(TextRejection::Inference)?;
    if job.queued && matches!(phase, Phase::Start) {
        let promoted = sqlx::query(
            "UPDATE public.deep_submissions d SET state='running',
            lease_token=$2,lease_until=clock_timestamp()+make_interval(secs=>$3)
            WHERE d.id=$1 AND d.state='queued' AND d.lease_token IS NULL
              AND d.inference_admission->'claim'=to_jsonb($2::uuid)
              AND NOT EXISTS (SELECT FROM public.deep_submissions p
                  WHERE p.session_id=d.session_id AND p.state='running')",
        )
        .bind(job.id)
        .bind(job.lease)
        .bind(LEASE_SECONDS as f64)
        .execute(&mut *tx)
        .await?;
        if promoted.rows_affected() != 1 {
            return Ok(None);
        }
    }
    let Some(row) = sqlx::query_as::<_, Submission>(
        "SELECT s.agent_id AS agent,s.id AS session,s.native_session,d.message_id AS anchor,
        s.target,d.inference_admission AS admission,d.stop_requested AS stopped,
        (s.closed_at IS NULL AND NOT s.workspace_bound AND s.workspace_id IS NULL AND NOT s.fork_pending
            AND COALESCE(d.lease_until>clock_timestamp(),false)) AS active
        FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
        WHERE d.id=$1 AND d.lease_token=$2 AND d.state='running' AND d.response_message_id IS NULL
            AND s.driver_code=$3 AND s.room_id=$4 AND s.requester_user_id=$5
            AND d.inference_admission @> '{\"native_external\":true}'
        FOR NO KEY UPDATE OF d,s",
    )
    .bind(job.id)
    .bind(job.lease)
    .bind(DRIVER)
    .bind(job.room)
    .bind(job.user_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let sent = row.admission.get("sent").is_some();
    let mut request = validate(&mut tx, job, &row, target, key).await?;
    if sent
        && row.target["metadata"]["galaris_extensions"] == true
        && !runtime_grants::lock_extension(
            &mut tx,
            &row.admission["native_runtime_grant"],
            row.agent,
            job.id,
        )
        .await?
    {
        request = None;
    }
    let sending = matches!(phase, Phase::Start | Phase::Renew) && request.is_some();
    if sending && sent != matches!(phase, Phase::Renew) {
        return Ok(None);
    }
    // Validate the frozen file before issuing any grant or marking a send.
    // A failed start already recorded a terminal storage failure.
    if sending
        && (sent
            || managed::start(&mut tx, job.lease)
                .await
                .map_err(|error| TextRejection::Inference(store_error(error)))?)
    {
        // A contextual prompt can contain editor selections and published
        // URIs absent from the message text. Only read the frozen inference
        // file for the first send. Renewals still verify the journal above.
        if !sent
            && let Some(req) = &mut request
            && row.admission.get("journal_digest").is_some()
            && row.admission["journal_digest"] != row.admission["digest"]
        {
            let input: Value = sqlx::query_scalar(
                "SELECT request FROM public.llm_inferences WHERE id=$1 FOR SHARE",
            )
            .bind(job.lease)
            .fetch_one(&mut *tx)
            .await?;
            let frozen = crate::app::inference::store::hydrate_input(job.lease, input)
                .await
                .map_err(|error| TextRejection::Inference(store_error(error)))?;
            let prompt = frozen["prompt"]
                .as_str()
                .ok_or(TextRejection::Inference(InferenceError::Forbidden))?;
            if row.admission["digest"] != digest(&req.system, &req.history, prompt) {
                return Err(TextRejection::Inference(InferenceError::Forbidden));
            }
            req.prompt = prompt.to_owned();
        }
        let changed=sqlx::query("UPDATE public.deep_submissions SET inference_admission=inference_admission||'{\"sent\":true}',
            lease_until=clock_timestamp()+make_interval(secs=>$2) WHERE id=$1 AND lease_until>clock_timestamp()")
            .bind(job.id).bind(LEASE_SECONDS as f64).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Ok(None);
        }
        if !sent
            && let Some(req) = &mut request
            && req.endpoint.extensions
        {
            let secret = runtime_grants::issue_deep(
                &mut tx,
                key.ok_or(TextRejection::Unsupported)?,
                row.agent,
                row.session,
                job.id,
                &req.endpoint.target,
            )
            .await?
            .ok_or(TextRejection::Unsupported)?;
            if req.endpoint.target.run_scoped_llm {
                req.session.inference = Some(
                    key.ok_or(TextRejection::Unsupported)?
                        .encrypt(&format!("deep-inference-v1:{secret}")),
                );
            }
            req.session.control = Some((row.agent, secret));
        }
        tx.commit().await?;
        return Ok(request);
    }
    let result = match phase {
        Phase::Finish(Some(result)) if sent && request.is_some() => Some(result),
        Phase::Finish(Some(result)) if sent && !row.stopped => {
            Some(redacted_failure(&result, InferenceError::Forbidden))
        }
        _ => None,
    };
    if !sending {
        if row.stopped {
            managed::cancel(&mut tx, job.lease).await
        } else {
            managed::finish(&mut tx, job.lease, result.as_ref()).await
        }
        .map_err(|error| TextRejection::Inference(store_error(error)))?;
    }
    let mut reply = None;
    let status = if row.stopped {
        "cancelled"
    } else if request.is_none() {
        "interrupted"
    } else if let Some(result) = result.filter(|result| result.success)
        && stored_reply(&mut tx, job, &row).await?
    {
        if let Some(native) = result
            .metadata
            .get("native_session")
            .and_then(Value::as_str)
        {
            sqlx::query("UPDATE public.deep_sessions SET native_session=$2 WHERE id=$1")
                .bind(row.session)
                .bind(native)
                .execute(&mut *tx)
                .await?;
        }
        reply = Some(
            publish_reply(
                &mut tx,
                Reply {
                    room_id: job.room,
                    agent_id: row.agent,
                    anchor_id: row.anchor,
                    text: &result.result,
                    source: ReplySource::Deep {
                        session_id: row.session,
                        submission_id: job.id,
                    },
                },
            )
            .await
            .map_err(TextRejection::Inference)?,
        );
        deep_stream::record_text_fallback(&mut tx, job.id, job.lease, &result.result)
            .await
            .map_err(TextRejection::Inference)?;
        "completed"
    } else {
        deep_event(
            &mut tx,
            job.id,
            "failure",
            json!({"code":"runtime","http_status":null}),
        )
        .await
        .map_err(TextRejection::Inference)?;
        "failed"
    };
    let changed = sqlx::query(
        "UPDATE public.deep_submissions SET state=$2,response_message_id=$3,lease_until=NULL,lease_token=NULL
        WHERE id=$1 AND ($2<>'completed' OR lease_until>clock_timestamp())",
    )
    .bind(job.id)
    .bind(status)
    .bind(reply)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 1 {
        if row.admission.get("native_runtime_grant").is_some() {
            crate::app::services::revoke_contexts_in(
                &mut tx,
                row.agent,
                &[format!("deep:{}:submission:{}", row.session, job.id)],
            )
            .await?;
        }
        tx.commit().await?;
    }
    Ok(None)
}

async fn live(pool: &PgPool, job: Job, key: Option<&Encryption>) -> Result<bool, TextRejection> {
    let renew = sqlx::query_scalar::<_, bool>(
        "SELECT lease_until < clock_timestamp()+make_interval(secs=>$3)
        FROM public.deep_submissions WHERE id=$1 AND lease_token=$2 AND state='running'
          AND NOT stop_requested AND lease_until>clock_timestamp()",
    )
    .bind(job.id)
    .bind(job.lease)
    .bind(f64::from(LEASE_SECONDS) / 2.0)
    .fetch_optional(pool)
    .await?;
    if renew != Some(true) {
        return Ok(renew.is_some());
    }
    Ok(transition(pool, job, key, Phase::Renew).await?.is_some())
}

async fn run(
    pool: PgPool,
    job: Job,
    key: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) -> Result<(), TextRejection> {
    let mut changes = crate::app::inference::store::Changes::new(job.lease);
    if let Some(request) = transition(&pool, job, key.as_deref(), Phase::Start).await? {
        let answer = crate::app::conversation::execution_port::events::AgentAttempt {
            call_id: request.call_id,
            attempt_id: job.id,
        }
        .supervised_with(
            request.endpoint.transport.stream(
                request.system,
                request.prompt,
                request.history,
                request.endpoint.deep_streaming,
                Some(request.session),
            ),
            &shutdown,
            async {
                loop {
                    // Subscribe before claiming. A notice accelerates the
                    // lease check but cannot authorize a remote send.
                    let delay = crate::app::signals::fallback(Duration::from_secs(1))
                        .min(Duration::from_secs(5));
                    let _ = tokio::time::timeout(delay, changes.changed()).await;
                    if !live(&pool, job, key.as_deref()).await? {
                        return Ok::<(), TextRejection>(());
                    }
                }
            },
        )
        .await?;
        transition(&pool, job, key.as_deref(), Phase::Finish(answer)).await?;
    }
    Ok(())
}

pub(crate) async fn serve_external_deep(
    pool: PgPool,
    key: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    let mut active = JoinSet::new();
    let mut scheduled = std::collections::HashMap::new();
    let mut tick = crate::app::signals::DEEP.clock(Duration::from_millis(500));
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>break,
            result=active.join_next_with_id(),if !active.is_empty()=>{
                tick.retry();
                match result {
                    Some(Ok((id, outcome))) => {
                        scheduled.remove(&id);
                        if !matches!(outcome, Ok(())) {
                            tracing::warn!("External Deep submission awaits reconciliation");
                        }
                    }
                    Some(Err(error)) => {
                        scheduled.remove(&error.id());
                        tracing::warn!("External Deep worker stopped unexpectedly");
                    }
                    None => {}
                }
            }
            _=tick.tick()=>{
                let jobs=sqlx::query_as::<_,Job>("SELECT d.id,d.state='queued' AS queued,
                    COALESCE(d.lease_token,(d.inference_admission->>'claim')::uuid) AS lease,
                    s.room_id AS room,s.requester_user_id AS user_id
                    FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
                    WHERE s.driver_code=$1
                        AND d.inference_admission @> '{\"native_external\":true}'
                        AND ((d.state='running' AND d.lease_token IS NOT NULL
                              AND (NOT (d.inference_admission ? 'sent') OR d.lease_until<=clock_timestamp()))
                             OR (d.state='queued' AND d.lease_token IS NULL
                                 AND pg_input_is_valid(d.inference_admission->>'claim','uuid')
                                 AND NOT EXISTS (SELECT FROM public.deep_submissions p
                                     WHERE p.session_id=d.session_id AND p.state='running')))
                    AND NOT d.id = ANY($2::uuid[])
                    ORDER BY d.lease_until,d.id").bind(DRIVER)
                    .bind(scheduled.values().copied().collect::<Vec<Uuid>>()).fetch_all(&pool).await;
                tick.deadline(sqlx::query_scalar("SELECT min(lease_until) FROM public.deep_submissions
                    WHERE state='running' AND inference_admission @> '{\"native_external\":true}'")
                    .fetch_one(&pool).await);
                match jobs{
                    Ok(jobs)=>for job in jobs {
                        tick.after(Duration::from_secs(10));
                        let Some(permit) = crate::core::health::rollout::enter() else { break };
                        let task = run(pool.clone(),job,key.clone(),shutdown.child_token());
                        let worker = active.spawn(async move {
                            let _permit = permit;
                            task.await
                        });
                        scheduled.insert(worker.id(), job.id);
                    },
                    Err(error)=>{tick.retry();tracing::warn!(%error,"Could not read the external Deep queue")},
                }
            }
        }
    }
    while active.join_next().await.is_some() {}
}

/// Live runtime authority covers exactly one sent submission. A caller may
/// hold the grant already, so do not wait behind stop/supersession locks.
pub(crate) async fn managed_deep_snapshot(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    context: &str,
    run: Uuid,
    grant: Uuid,
    token: i32,
) -> Result<Option<Value>, sqlx::Error> {
    let mut job = None;
    for delay in runtime_grants::LOCK_RETRY_MS {
        job=sqlx::query_as::<_,Job>("SELECT d.id,d.lease_token AS lease,s.room_id AS room,s.requester_user_id AS user_id,false AS queued
 FROM public.deep_submissions d JOIN public.deep_sessions s ON d.session_id=s.id JOIN public.messenger_rooms r ON r.id=s.room_id
 WHERE d.id=$1 AND s.agent_id=$2 AND d.state='running' AND d.lease_token IS NOT NULL AND d.lease_until>clock_timestamp() AND NOT d.stop_requested
 AND d.inference_admission @> '{\"native_external\":true,\"sent\":true}' AND d.inference_admission->'native_runtime_grant'=to_jsonb($3::uuid)
 AND 'deep:'||s.id::text||':submission:'||d.id::text=$4 AND s.closed_at IS NULL AND s.driver_code='openai_messages'
 AND NOT s.workspace_bound AND s.workspace_id IS NULL AND NOT s.fork_pending AND d.response_message_id IS NULL
 FOR NO KEY UPDATE OF r,d,s SKIP LOCKED").bind(run).bind(agent).bind(grant).bind(context).fetch_optional(&mut **tx).await?;
        if job.is_some() || delay == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
    let Some(job) = job else { return Ok(None) };
    let row=sqlx::query_as::<_,Submission>("SELECT s.agent_id AS agent,s.id AS session,s.native_session,d.message_id AS anchor,s.target,d.inference_admission AS admission,false AS stopped,true AS active FROM public.deep_submissions d JOIN public.deep_sessions s ON d.session_id=s.id WHERE d.id=$1")
 .bind(run).fetch_one(&mut **tx).await?;
    let Ok(target) = native_input::lock_target(tx, job.room, job.user_id).await else {
        return Ok(None);
    };
    let request = match validate(tx, job, &row, target, Some(key)).await {
        Ok(Some(req))
            if req.endpoint.extensions && req.endpoint.target.principal == Some(token) =>
        {
            req
        }
        Err(TextRejection::Storage(error)) => return Err(error),
        _ => return Ok(None),
    };
    Ok(Some(
        json!({"room":job.room,"requester":job.user_id,"submission":run,"agent_call":request.call_id,"input":row.admission["digest"],"target":row.target,"native":row.native_session}),
    ))
}
