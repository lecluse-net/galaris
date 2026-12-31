//! Managed Work text execution on an independently operated endpoint.
//! Commit the send marker before leaving PostgreSQL. If a worker disappears,
//! a later worker can close an expired attempt, but cannot repeat the POST.
use super::*;
mod children;
mod profile;
mod recovery;
pub(super) mod waiting;
pub(super) use crate::app::harnesses::external::DRIVER;
use crate::app::services::runtime_grants;
use crate::app::{
    orchestration::execution::managed,
    inference::contracts::AIResult, orchestration::events::redacted_failure,
    harnesses::external::{Endpoint, Target, resolve},
    orchestration::work::result_content,
};
pub(in crate::app::orchestration::work) use recovery::retry_external;
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
pub(super) struct Context {
    #[serde(default)]
    pub agent_api: bool,
    pub agent: i32,
    pub owner: i32,
    pub requester: i32,
    pub actor: i32,
    pub role: Option<i32>,
    pub chat_link: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct Reservation {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contributions: Vec<Uuid>,
    context: Context,
    target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempt_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_token: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    system: String,
}

pub(super) async fn previous(tx: &mut Tx<'_>, work: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT a.id FROM public.work_attempts a JOIN public.work w ON w.id=a.work_id
        WHERE w.id=$1 AND a.worker_id=$2 AND a.attempt_number=w.attempt_count AND a.data ? 'native_external'
          AND ((w.status='EXEC' AND w.lease_owner=$2 AND a.lease_token=w.lease_token
                AND a.status='CLAIMED' AND a.finished_at IS NULL)
            OR (w.status IN ('SUCCESS','ERROR') AND a.finished_at IS NOT NULL))",
    )
    .bind(work)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await
}

async fn capacity(tx: &mut Tx<'_>, work: Uuid, agent: i32, owner: i32) -> Result<(), LaunchError> {
    use crate::app::harnesses::configuration::{self, ReadError};
    let policy = configuration::load_for_execution(tx, DRIVER)
        .await
        .map_err(|error| match error {
            ReadError::InvalidStoredPolicy => LaunchError::Unsupported,
            ReadError::Database(error) => error.into(),
        })?;
    check_capacity(tx, work, agent, owner, policy.max_parallel_work_items).await
}

pub(super) async fn launch(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    work: Uuid,
    context: Context,
    constraints: WorkConstraints<'_>,
    contact_infos: &[Value],
    encryption: Option<&Encryption>,
    prepared_target: Option<&Target>,
) -> Result<Uuid, LaunchError> {
    let target = resolve(tx, context.agent, encryption)
        .await?
        .ok_or(LaunchError::Unsupported)?
        .target;
    if target.principal.is_none()
        || context.chat_link.is_some() != prepared_target.is_some()
        || prepared_target.is_some_and(|expected| expected != &target)
    {
        return Err(LaunchError::Forbidden);
    }
    let explicit = constraints.forced_route.is_some();
    let policy = DriverPolicy::for_driver(Some(DRIVER)).map_err(|_| LaunchError::Unsupported)?;
    // Derive sender context from the admitted input only. Serialized client
    // history and model-authored Work data cannot supply these fields.
    let messaging = if let Some(link) = context.chat_link {
        Some(
            sqlx::query_scalar::<_, Value>(
                "SELECT jsonb_build_object('platform','internal','room_id',r.external_id,
              'connection_id',m.connection_id::text,'message_id',m.id::text,
              'conversation_round_id',l.round_id::text,'user_id',u.external_id,
              'user_name',u.display_name,'sender_is_ai','False')
            FROM public.work w JOIN public.conversation_work_links l ON l.work_id=w.id
            JOIN public.messenger_messages m ON m.id=w.messenger_message_id
            JOIN public.messenger_rooms r ON r.id=m.messenger_room_id
            JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id
            WHERE w.id=$1 AND l.id=$2 AND u.galaris_user_id=$3 AND NOT u.is_ai
              AND m.requester_user_id=$3 AND m.deleted_at IS NULL AND m.platform='internal'
            FOR SHARE OF m,r,u,l",
            )
            .bind(work)
            .bind(link)
            .bind(context.requester)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(LaunchError::Forbidden)?,
        )
    } else {
        context.agent_api.then(|| json!({"platform":"openai"}))
    };
    let prompt = match messaging {
        Some(value) => {
            let encoded = value
                .to_string()
                .replace('<', "\\u003c")
                .replace('>', "\\u003e");
            format!(
                "<galaris_message_context>\n{encoded}\n</galaris_message_context>\n{}",
                constraints.current_message
            )
        }
        None => constraints.current_message.to_owned(),
    };
    let DispatchSelection::Deterministic { decision, .. } =
        work_dispatch(policy, constraints).map_err(|_| LaunchError::Unsupported)?
    else {
        return Err(LaunchError::Unsupported);
    };
    if decision.choice.route != Route::Exec || decision.choice.effort != Effort::Standard {
        return Err(LaunchError::Unsupported);
    }
    let profile = crate::app::agent::lock_work_profile(tx, context.agent, true)
        .await?
        .ok_or(LaunchError::Unsupported)?;
    let system = catalog::system_prompt(tx, context.agent, &profile).await?;
    let language = super::runtime::language_code(decision.language);
    let system =
        format!("{system}\nWork language: {language}");
    capacity(tx, work, context.agent, context.owner).await?;
    let actor = context.actor;
    let reservation = Reservation {
        contributions: Vec::new(),
        attempt_id: None,
        lease_token: None,
        original_prompt: None,
        context,
        target,
        prompt,
        system,
    };
    let attempt = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let run = Uuid::new_v4();
    let identity = json!({"schema_version":"galaris.agent-run-identity/v1","work_id":work,
        "attempt_id":attempt,"request_run_id":run,"driver_code":DRIVER,"effort":"standard",
        "execution_target":{"metadata":{"streams_ai_messages":false}}});
    let updated = sqlx::query(
        "UPDATE public.work SET status='EXEC',attempt_count=2,effort='standard',
        dispatch_result=$2,lease_owner=$3,lease_token=$4,lease_expires_at=clock_timestamp()+make_interval(secs=>$5::integer),
        updated_at=clock_timestamp(),updated_by=$6,revision=revision+1,
        data=COALESCE(data,'{}')||jsonb_build_object('_agent_run_identity',$7::jsonb)
        WHERE id=$1 AND status='CREATE' AND lease_owner=$3 AND lease_token IS NULL
          AND NOT paused AND NOT cancel_requested AND deleted_at IS NULL",
    )
    .bind(work)
    .bind(deterministic_dispatch(&decision, DRIVER, policy, contact_infos))
    .bind(WORKER)
    .bind(lease)
    .bind(LEASE_SECONDS)
    .bind(actor)
    .bind(&identity)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    let mut dispatch = json!({"driver_code":DRIVER, "executor_attempt":attempt});
    let marker = profile::admit(store, tx, work, attempt, lease, run, &reservation).await?;
    let mut metadata = json!({"agent_run":identity,"native_external":marker});
    if let Some(id) = reservation.context.chat_link {
        let link = ChatLink {
            id,
            role_id: reservation.context.role,
        };
        link.mark_attempt(&mut dispatch);
        link.mark_attempt(&mut metadata);
        if explicit {
            metadata["native_exec_forced"] = json!(true);
        }
    }
    record_deterministic_dispatch_in(tx, work, dispatch).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
        VALUES ($1,$2,2,'DISPATCH','CLAIMED',$3,$4,$5)",
    )
    .bind(attempt)
    .bind(work)
    .bind(WORKER)
    .bind(lease)
    .bind(metadata)
    .execute(&mut **tx)
    .await?;
    crate::core::websocket::notify(tx, "work.wake", None, Value::Null).await?;
    Ok(attempt)
}

#[derive(FromRow)]
struct Attempt {
    call_id: Uuid,
    id: Uuid,
    lease: Uuid,
    sent: bool,
    resume: bool,
    active: bool,
    live: bool,
    held: sqlx::types::Json<Reservation>,
}

async fn lock(tx: &mut Tx<'_>, work: Uuid) -> Result<Option<Attempt>, sqlx::Error> {
    let attempt = sqlx::query_as(
        "SELECT a.id,(a.data->'agent_run'->>'request_run_id')::uuid AS call_id,w.lease_token AS lease,a.data ? 'external_sent' AS sent,a.data ? 'native_resume_pending' AS resume,
        (w.status='EXEC' AND NOT w.cancel_requested AND NOT w.paused AND w.deleted_at IS NULL) AS active,
        COALESCE(w.lease_expires_at>clock_timestamp(),false) AS live,a.data->'native_external' AS held
        FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
        WHERE w.id=$1 AND a.worker_id=$2 AND w.lease_owner=$2 AND a.status='CLAIMED'
            AND a.finished_at IS NULL AND a.data ? 'native_external'
        FOR NO KEY UPDATE OF w,a",
    )
    .bind(work)
    .bind(WORKER)
    .fetch_optional(&mut **tx)
    .await?;
    restore(tx, work, attempt).await
}

async fn restore(
    tx: &mut Tx<'_>,
    work: Uuid,
    mut attempt: Option<Attempt>,
) -> Result<Option<Attempt>, sqlx::Error> {
    if let Some(current) = &mut attempt
        && !current.held.restore(tx, work, current.call_id).await?
    {
        // A missing file must still let the owner settle or cancel the run.
        current.held.prompt.clear();
    }
    Ok(attempt)
}

async fn authorized(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: &Attempt,
    key: Option<&Encryption>,
) -> Result<Option<Endpoint>, sqlx::Error> {
    if !attempt.active || !attempt.live {
        return Ok(None);
    }
    target_for(tx, work, attempt, key).await
}

async fn target_for(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: &Attempt,
    key: Option<&Encryption>,
) -> Result<Option<Endpoint>, sqlx::Error> {
    let held = &attempt.held.0;
    if held.prompt.is_empty() {
        return Ok(None);
    }
    let c = &held.context;
    if c.agent_api {
        if c.chat_link.is_some()
            || c.actor != c.requester
            || !super::openai::valid_source(tx, work, c.agent).await?
        {
            return Ok(None);
        }
    } else if c.chat_link.is_some() {
        if !crate::app::orchestration::work::inference::valid_chat_work_source_in(tx, work, attempt.id).await? {
            return Ok(None);
        }
    } else if !crate::app::orchestration::work::native_read::Scope::may_edit(tx, c.actor, c.role, c.owner).await? {
        return Ok(None);
    }
    let scope = sqlx::query_scalar::<_, i32>(
        "SELECT g.id FROM public.work w
        JOIN public.agents g ON g.id=w.agent_id JOIN public.users u ON u.id=w.requester_user_id
        WHERE w.id=$1 AND g.id=$2 AND g.user_id=$3 AND u.id=$4 AND u.is_active
           AND g.deleted_at IS NULL FOR SHARE OF g,u",
    )
    .bind(work)
    .bind(c.agent)
    .bind(c.owner)
    .bind(c.requester)
    .fetch_optional(&mut **tx)
    .await?;
    if scope.is_none()
        || !super::delegation::evidence_allowed(tx, work, c.agent, c.requester, &held.contributions)
            .await?
    {
        return Ok(None);
    }
    Ok(resolve(tx, c.agent, key)
        .await?
        .filter(|e| e.target.principal.is_some() && e.target == held.target))
}

/// Resolve only the grant recorded on this attempt. Older runtimes use a
/// separate snapshot and cannot transfer credentials to this worker.
pub(crate) async fn managed_snapshot(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    work: Uuid,
    attempt: Uuid,
    run: Uuid,
    grant: Uuid,
    token: i32,
    control: bool,
) -> Result<Option<Value>, sqlx::Error> {
    // MCP already holds the grant. Never wait here for a cancellation
    // transaction holding the Work locks and retiring that same grant.
    // A just-rejected request can still be rolling its transaction back
    // when the next valid call arrives. Retry short lock contention without
    // queuing behind cancellation, which may itself need the grant lock.
    for delay in runtime_grants::LOCK_RETRY_MS {
        let available=sqlx::query_scalar::<_,Uuid>("SELECT a.id FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id WHERE w.id=$1 AND a.id=$2 FOR NO KEY UPDATE OF w,a SKIP LOCKED")
            .bind(work).bind(attempt).fetch_optional(&mut **tx).await?;
        if available.is_some() {
            break;
        }
        if delay == 0 {
            return Ok(None);
        }
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
    let current = match lock(tx, work).await? {
        Some(current) if current.live && current.active => current,
        None if control => match waiting::held(tx, work).await? {
            Some(current) => current,
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    if current.id != attempt
        || !current.sent
        || current.call_id != run
        || current.held.context.agent != agent
        || current.held.target.principal != Some(token)
        || target_for(tx, work, &current, Some(key)).await?.is_none()
    {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT jsonb_build_object('work_id',w.id,'objective',w.objective,'effort',w.effort)
        FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
        WHERE w.id=$1 AND a.id=$2 AND a.data->'native_runtime_grant'=to_jsonb($3::uuid)",
    )
    .bind(work)
    .bind(attempt)
    .bind(grant)
    .fetch_optional(&mut **tx)
    .await
}

async fn network_retry(tx: &mut Tx<'_>) -> Result<Value, sqlx::Error> {
    use crate::core::params::{lock_stored_values, normalized_runtime_value};
    let names = [
        "WORK_NETWORK_MAX_ATTEMPTS",
        "WORK_NETWORK_RETRY_BASE_SECONDS",
        "WORK_NETWORK_RETRY_MAX_SECONDS",
    ];
    let rows = lock_stored_values(tx, &names).await?;
    let read =
        |name: &str| normalized_runtime_value(name, rows.get(name).and_then(|v| v.as_deref()));
    Ok(
        json!({"max_attempts":read(names[0]).and_then(|n|n.parse::<u32>().ok()).unwrap_or(8),
        "base_seconds":read(names[1]).and_then(|n|n.parse::<f64>().ok()).unwrap_or(30.),
        "max_seconds":read(names[2]).and_then(|n|n.parse::<f64>().ok()).unwrap_or(300.)}),
    )
}

async fn live(
    pool: &PgPool,
    work: Uuid,
    attempt: Uuid,
    lease: Uuid,
    key: Option<&Encryption>,
) -> Result<bool, LaunchError> {
    let renew = sqlx::query_scalar::<_, bool>(
        "SELECT lease_expires_at < clock_timestamp()+make_interval(secs=>$3)
         FROM public.work WHERE id=$1 AND lease_token=$2 AND status='EXEC'
           AND lease_expires_at>clock_timestamp() AND NOT cancel_requested
           AND NOT paused AND deleted_at IS NULL",
    )
    .bind(work)
    .bind(lease)
    .bind(f64::from(LEASE_SECONDS) / 2.0)
    .fetch_optional(pool)
    .await?;
    if renew != Some(true) {
        return Ok(renew.is_some());
    }
    let mut tx = pool.begin().await?;
    let Some(current) = lock(&mut tx, work).await? else {
        return Ok(false);
    };
    if current.id != attempt
        || current.lease != lease
        || !current.sent
        || authorized(&mut tx, work, &current, key).await?.is_none()
    {
        return Ok(false);
    }
    let updated = sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()+make_interval(secs=>$2::integer)
        WHERE id=$1 AND lease_expires_at>clock_timestamp()",
    )
    .bind(work)
    .bind(LEASE_SECONDS)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(updated.rows_affected() == 1)
}

/// A stopped or expired unsent reservation does not require a transport.
/// Check the exact lease again before closing it. An expired sent actor
/// must instead follow the sealed recovery path when a slot is available.
pub(super) async fn retire(
    pool: &PgPool,
    work: Uuid,
    lease: Uuid,
) -> Result<(), LaunchError> {
    let mut tx = pool.begin().await?;
    if let Some(attempt) = lock(&mut tx, work).await?
        && attempt.lease == lease
        && (!attempt.active || (!attempt.live && !attempt.sent))
    {
        finish(&mut tx, work, &attempt, None).await?;
        tx.commit().await?;
    }
    Ok(())
}

pub(super) async fn run(
    pool: &PgPool,
    work: Uuid,
    key: Option<&Encryption>,
    shutdown: tokio_util::sync::CancellationToken,
) -> Result<(), LaunchError> {
    let mut control = crate::app::work::Control::subscribe(pool, work);
    let mut tx = pool.begin().await?;
    let Some(attempt) = lock(&mut tx, work).await? else {
        return Ok(());
    };
    if attempt.sent && attempt.live && attempt.active && !attempt.resume {
        return Ok(());
    }
    let (attempt, recovered) = if attempt.sent
        && attempt.active
        && (!attempt.live || attempt.resume)
        && attempt.held.target.principal.is_some()
    {
        let saved = match key {
            Some(key) => recovery::reclaim(&mut tx, work, &attempt, key).await?,
            None => None,
        };
        let Some((current, secret)) = saved else {
            finish(&mut tx, work, &attempt, None).await?;
            return Ok(tx.commit().await?);
        };
        (current, Some(secret))
    } else {
        (attempt, None)
    };
    let Some(endpoint) = authorized(&mut tx, work, &attempt, key).await? else {
        finish(&mut tx, work, &attempt, None).await?;
        return Ok(tx.commit().await?);
    };
    if attempt.held.managed()
        && !managed::start(&mut tx, attempt.call_id)
            .await
            .map_err(execution::store_error)?
    {
        let mut failure = AIResult::from_prompts(String::new(), String::new());
        failure.fail(InferenceError::Storage);
        finish(&mut tx, work, &attempt, Some(failure)).await?;
        return Ok(tx.commit().await?);
    }
    sqlx::query(
        "UPDATE public.work_attempts SET data=data||'{\"external_sent\":true}' WHERE id=$1",
    )
    .bind(attempt.id)
    .execute(&mut *tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()+make_interval(secs=>$2::integer)
        WHERE id=$1 AND lease_expires_at>clock_timestamp()",
    )
    .bind(work)
    .bind(LEASE_SECONDS)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(());
    }
    let token = endpoint.target.principal.ok_or(LaunchError::Forbidden)?;
    let (secret, retry) = if let Some(secret) = recovered {
        (Arc::<str>::from(secret), None)
    } else {
        let key = key.ok_or(LaunchError::Forbidden)?;
        let Some(secret) = runtime_grants::issue_work(
            &mut tx,
            key,
            attempt.held.context.agent,
            work,
            attempt.id,
            attempt.call_id,
            &endpoint.target,
        )
        .await?
        else {
            finish(&mut tx, work, &attempt, None).await?;
            return Ok(tx.commit().await?);
        };
        recovery::save(&mut tx, attempt.id, key, &secret).await?;
        (
            Arc::<str>::from(secret),
            Some(network_retry(&mut tx).await?),
        )
    };
    let continuation = waiting::continuation(&mut tx, attempt.id).await?;
    tx.commit().await?;
    let held = attempt.held.0;
    let sent = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let mut transport = endpoint.transport;
    if endpoint.extensions {
        transport.work_identity = Some(crate::bridge::openai_messages::WorkIdentity {
            run_scoped_llm: endpoint.target.run_scoped_llm,
            work,
            agent: held.context.agent,
            run: attempt.call_id,
        });
    }
    let transport = Arc::new(transport);
    let events = transport.clone().managed(
        held.system,
        held.prompt,
        secret.clone(),
        retry,
        sent.clone(),
        continuation,
    );
    let answer = crate::app::orchestration::events::AgentAttempt {
        call_id: attempt.call_id,
        attempt_id: attempt.id,
    }
    .supervised_with(events, &shutdown, async {
        loop {
            control.wait().await;
            if !live(pool, work, attempt.id, attempt.lease, key).await? {
                return Ok::<(), LaunchError>(());
            }
        }
    })
    .await?;
    let mut tx = pool.begin().await?;
    let Some(current) = lock(&mut tx, work).await? else {
        // Force termination can retire the lease before the transport
        // notices it. A replacement observer must never be cancelled.
        if sent.load(std::sync::atomic::Ordering::Acquire) {
            let terminated=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.work_attempts a WHERE a.work_id=$1 AND a.id=$2
                AND a.lease_token=$3 AND a.status='CANCELLED' AND a.data->'force_terminated'='true'::jsonb
                AND NOT EXISTS(SELECT FROM public.runtime_run_grants g WHERE g.run_key=$4 AND g.active))")
                .bind(work).bind(attempt.id).bind(attempt.lease).bind(attempt.call_id).fetch_one(&mut *tx).await?;
            tx.commit().await?;
            if terminated && !transport.stop(&secret).await {
                tracing::warn!(%work,"Managed Harness force stop was not confirmed");
            }
        }
        return Ok(());
    };
    if current.id != attempt.id || current.lease != attempt.lease || !current.sent {
        return Ok(());
    }
    if current.active && !current.live {
        // Only a new observer holding a fresh lease may publish a result.
        return Ok(());
    }
    let allowed = current.active
        && !current.held.prompt.is_empty()
        && runtime_grants::resolve(
            &mut tx,
            key.ok_or(LaunchError::Forbidden)?,
            &secret,
            current.held.context.agent,
            token,
        )
        .await?
        .is_some();
    // A worker shutdown is not a request to cancel the remote operation.
    // Yield the lease and keep the sealed actor identity for the next observer.
    if allowed
        && answer.is_none()
        && shutdown.is_cancelled()
        && sent.load(std::sync::atomic::Ordering::Acquire)
    {
        sqlx::query("UPDATE public.work_attempts SET data=jsonb_set(data,'{agent_checkpoint,status}',to_jsonb('interrupted'::text)) WHERE id=$1")
        .bind(current.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp() WHERE id=$1 AND lease_token=$2")
        .bind(work).bind(current.lease).execute(&mut *tx).await?;
        return Ok(tx.commit().await?);
    }
    let mut answer = answer;
    if allowed
        && let Some(result) = answer.as_ref().filter(|r| r.success)
        && let Some(request) = result.metadata.get("runtime_wait")
    {
        if waiting::park(&mut tx, work, &current, request).await? {
            return Ok(tx.commit().await?);
        }
        answer = Some(redacted_failure(
            result,
            InferenceError::Protocol("Invalid authorization wait."),
        ));
    }
    if allowed
        && current.held.target.gateway
        && let Some(result) = answer.as_mut()
        && !crate::app::inference::run_usage::apply_gateway_usage(
            &mut tx,
            current.call_id,
            current.held.context.agent,
            result,
        )
        .await?
    {
        answer = None;
    }
    if allowed && let Some(result) = answer.as_ref().filter(|r| r.success) {
        if children::park(&mut tx, work, &current, result).await? {
            return Ok(tx.commit().await?);
        }
        if result.metadata.get("runtime_children") == Some(&Value::Bool(true)) {
            answer = Some(redacted_failure(
                result,
                InferenceError::Protocol("Invalid child wait."),
            ));
        }
    }
    let failed = answer.as_ref().is_none_or(|result| !result.success);
    if !allowed {
        answer = answer.map(|result| redacted_failure(&result, InferenceError::Forbidden));
    }
    finish(&mut tx, work, &current, answer).await?;
    tx.commit().await?;
    if failed && sent.load(std::sync::atomic::Ordering::Acquire) {
        if transport.stop(&secret).await {
            sqlx::query("UPDATE public.work_attempts SET data=data||'{\"external_stopped\":true}' WHERE id=$1 AND work_id=$2 AND lease_token=$3 AND status='ERROR' AND data->'native_runtime_grant' IS NOT NULL")
           .bind(current.id).bind(work).bind(current.lease).execute(pool).await?;
        } else {
            tracing::warn!(%work,"Managed Harness stop was not confirmed");
        }
    }
    Ok(())
}

async fn finish(
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: &Attempt,
    answer: Option<AIResult>,
) -> Result<(), LaunchError> {
    if attempt.held.target.principal.is_some() {
        crate::app::services::revoke_contexts_in(
            tx,
            attempt.held.context.agent,
            &[format!("work:{work}")],
        )
        .await?;
    }
    if attempt.held.managed() {
        managed::finish(tx, attempt.call_id, answer.as_ref())
            .await
            .map_err(execution::store_error)?;
    }
    let (mut status, cost, mut projection, mut feedback, mut error) = match answer {
        Some(result) if result.success => (
            "SUCCESS",
            result.cost,
            execution_result(&result, None)?,
            result.result,
            None,
        ),
        other => {
            let error = "External Work execution failed or lost its authorization.";
            let mut failed =
                other.unwrap_or_else(|| AIResult::from_prompts(String::new(), String::new()));
            failed.success = false;
            failed.metadata.insert("error".into(), json!(error));
            let mut projection = execution_result(&failed, Some(error))?;
            if attempt.sent {
                projection["failure"]["effects"] = json!("possible");
                projection["failure"]["code"] = json!("effect_unknown");
                projection["failure"]["retry"] = json!("reconcile");
                projection["metadata"]["runtime_status"] = json!("outcome_unknown");
            }
            (
                "ERROR",
                failed.cost,
                projection,
                error.to_owned(),
                Some(error),
            )
        }
    };
    if attempt.held.managed() {
        if !result_content::compact(tx, work, attempt.call_id, &mut projection).await?
            && status == "SUCCESS"
        {
            // A failed volume cannot turn an uncommitted provider result
            // into a successful Work or invite another paid send.
            let message = "External Work result storage failed.";
            let mut failed = AIResult::from_prompts(String::new(), String::new());
            failed.fail(InferenceError::Storage);
            failed.cost = cost;
            projection = execution_result(&failed, Some(message))?;
            projection["failure"]["effects"] = json!("possible");
            projection["failure"]["retry"] = json!("reconcile");
            status = "ERROR";
            feedback = message.to_owned();
            error = Some(message);
        }
        feedback = result_content::preview(&feedback);
    }
    let updated = sqlx::query(
        "UPDATE public.work SET
        status=CASE WHEN status='EXEC' THEN $3::workstatus ELSE status END,
        execution_result=CASE WHEN status='EXEC' THEN $4 ELSE execution_result END,
        cost=cost+$5,feedback=CASE WHEN status='EXEC' THEN $6 ELSE feedback END,
        last_error=CASE WHEN status='EXEC' THEN $7 ELSE last_error END,
        lease_token=NULL,lease_owner=CASE WHEN $8 THEN lease_owner END,lease_expires_at=NULL,cancel_requested=false,
        next_attempt_at=NULL,data=data-'_agent_run_identity',updated_at=clock_timestamp(),revision=revision+1
        WHERE id=$1 AND lease_token=$2 AND ($3::workstatus='ERROR' OR lease_expires_at>clock_timestamp())",
    )
    .bind(work)
    .bind(attempt.lease)
    .bind(status)
    .bind(projection)
    .bind(cost)
    .bind(feedback)
    .bind(error)
    .bind(attempt.held.context.chat_link.is_some())
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    sqlx::query("UPDATE public.work_attempts SET status=$2,cost=$3,error=$4,retryable=false,finished_at=clock_timestamp(),
        data=CASE WHEN data ? 'agent_checkpoint' THEN jsonb_set(data,'{agent_checkpoint,status}',
            to_jsonb(CASE WHEN $2='SUCCESS' THEN 'completed'::text ELSE 'outcome_unknown'::text END)) #- '{agent_checkpoint,data,run_context}' ELSE data END
        WHERE id=$1").bind(attempt.id).bind(status).bind(cost).bind(error).execute(&mut **tx).await?;
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":work})).await?;
    Ok(())
}
