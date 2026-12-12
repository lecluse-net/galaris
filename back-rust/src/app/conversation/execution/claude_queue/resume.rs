//! Discover native parked Deep turns whose human decision has settled.

use chrono::{DateTime, Utc};
use sqlx::{Acquire, FromRow, PgConnection};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use crate::app::{
    conversation::approval_wait::{closed_waiting_evidence, fail_waiting_approval, prepare_resume},
    llm::{
        embedded_limit::{self, LimitError},
        store::InferenceState,
    },
    services::team_directory::approval::InactiveStatus,
};

use super::super::persist_enqueue;
use super::{
    DeepClaim, Encryption, InferenceError, InferenceRequest, InferenceStore, LEASE_SECONDS,
    OriginClaim, PgPool, Postgres, RESUME_WORKER, Transaction, Uuid, WORKER, WORKER_INTERVAL,
    decode_claim, store_error,
};

mod recovery;
pub(in super::super) use recovery::recover_unstarted;

const BATCH_SIZE: i64 = 20;

#[derive(Debug, FromRow)]
pub(in super::super) struct WakeCandidate {
    pub request_id: Uuid,
    pub room_id: Uuid,
    pub submission_id: Uuid,
}

pub(super) async fn serve(pool: &PgPool, encryption: &Encryption, shutdown: &CancellationToken) {
    let store = InferenceStore::new(pool.clone());
    let mut after = None;
    let mut clock = tokio::time::interval(WORKER_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = clock.tick() => {}
        }
        let polled = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            polled = poll(pool, after) => polled,
        };
        let pending = match polled {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(%error, "Could not read the parked Deep Claude queue");
                continue;
            }
        };
        after = pending
            .last()
            .filter(|_| pending.len() == BATCH_SIZE as usize)
            .map(|entry| entry.request_id);
        for candidate in pending {
            let reserved = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                reserved = process(pool, &store, encryption, &candidate) => reserved,
            };
            match reserved {
                Ok(()) | Err(InferenceError::Forbidden) => {}
                Err(error) => tracing::warn!(submission_id=%candidate.submission_id, %error,
                    "Deep Claude approval awaits recovery"),
            }
        }
    }
}

async fn poll(pool: &PgPool, after: Option<Uuid>) -> Result<Vec<WakeCandidate>, InferenceError> {
    let mut connection = pool.acquire().await.map_err(|_| InferenceError::Storage)?;
    let ready: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.service_action_authorizations') IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if !ready {
        return Ok(Vec::new());
    }
    candidates(&mut connection, after).await
}

async fn process(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: &Encryption,
    candidate: &WakeCandidate,
) -> Result<(), InferenceError> {
    let mut db = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    reserve_ready(&mut db, store, encryption, candidate).await?;
    db.commit().await.map_err(|_| InferenceError::Storage)
}

/// This query only discovers work. The caller must lock and open the sealed
/// checkpoint to identify which decision belongs to this invocation.
/// Scan with a cursor so unrelated or stale candidates do not block later rooms.
pub(in super::super) async fn candidates(
    db: &mut PgConnection,
    after: Option<Uuid>,
) -> Result<Vec<WakeCandidate>, InferenceError> {
    sqlx::query_as(
        "SELECT a.id AS request_id, s.room_id, d.id AS submission_id
         FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id
         JOIN public.service_action_authorizations a
           ON a.context_key = 'deep:' || s.id::text || ':submission:' || d.id::text
           AND a.agent_id = s.agent_id
         WHERE d.state = 'waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
           AND NOT d.stop_requested AND d.response_message_id IS NULL
           AND d.encrypted_checkpoint IS NOT NULL AND s.closed_at IS NULL
           AND s.driver_code = 'claude_embedded'
           AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb
           AND a.runtime = 'internal' AND a.source = 'mcp' AND a.capability_kind = 'tool'
           AND a.capability_name IN ('team_list','team_members','agent_list') AND NOT a.dispatch_expected
           AND (a.mode='ask' OR (a.policy_source='connection' AND a.decision_source='human'
                AND (a.mode='enabled' AND a.status IN ('approved','completed','expired','invalidated')
                     OR a.mode='disabled' AND a.status='denied')))
           AND (a.status IN ('approved','completed') AND a.decision_source = 'human' AND a.decided_at IS NOT NULL
                OR a.status IN ('denied','expired','invalidated')
                OR a.status = 'pending' AND a.expires_at <= clock_timestamp())
           AND ($1::uuid IS NULL OR a.id > $1)
         ORDER BY a.id LIMIT $2",
    )
    .bind(after)
    .bind(BATCH_SIZE)
    .fetch_all(db)
    .await
    .map_err(|_| InferenceError::Storage)
}

/// The previous process may still be recording its logical result even with
/// its source lease retired. Wait for the terminal journal before resuming.
async fn original_request(
    db: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    previous: &DeepClaim,
    requester: i32,
) -> Result<Option<(InferenceRequest, Option<DateTime<Utc>>)>, InferenceError> {
    let Some((request, authority, state, _)) = store
        .terminal_in(db, previous.lease_token)
        .await
        .map_err(store_error)?
    else {
        return Ok(None);
    };
    let request: InferenceRequest =
        serde_json::from_value(request).map_err(|_| InferenceError::Storage)?;
    let OriginClaim::Deep(bound) = decode_claim(previous.lease_token, &request, &authority)? else {
        return Err(InferenceError::Forbidden);
    };
    if bound != *previous
        || authority.requester_user_id != Some(requester)
        || authority.scheduled_worker.as_deref() != Some(WORKER)
        || authority.source_id.as_deref()
            != Some(
                format!(
                    "deep:{}:submission:{}",
                    previous.session_id, previous.submission_id
                )
                .as_str(),
            )
        || !matches!(state, InferenceState::Failed | InferenceState::Interrupted)
    {
        return Err(InferenceError::Forbidden);
    }

    // The approval interval does not buy another global execution deadline.
    let (deadline_at, expired): (Option<DateTime<Utc>>, bool) = sqlx::query_as(
        "SELECT deadline_at, coalesce(deadline_at <= clock_timestamp(),false)
         FROM public.llm_inferences WHERE id=$1",
    )
    .bind(previous.lease_token)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if expired {
        return Err(InferenceError::Deadline);
    }
    Ok(Some((request, deadline_at)))
}

/// Count physical requests across the old and new inference operations. The
/// gateway repeats this check before admitting the next provider request.
async fn admit_remaining_budget(
    db: &mut Transaction<'_, Postgres>,
    original: &DeepClaim,
    request: &InferenceRequest,
) -> Result<(), InferenceError> {
    embedded_limit::enforce(
        db,
        request.run_id,
        original.agent_id,
        request.origin,
        &request.purpose,
        original.request_limit,
    )
    .await
    .map_err(|error| match error {
        LimitError::InvalidClaim => InferenceError::Forbidden,
        LimitError::Exhausted => InferenceError::BudgetExhausted,
        LimitError::Storage => InferenceError::Storage,
    })
}

/// Consume the exact resolved approval and reserve the next run segment in the
/// same transaction. The caller commits both before waking any provider work.
pub(in super::super) async fn reserve_ready(
    db: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    encryption: &Encryption,
    candidate: &WakeCandidate,
) -> Result<Option<Uuid>, InferenceError> {
    let mut scoped = db.begin().await.map_err(|_| InferenceError::Storage)?;
    let reserved = reserve_in(&mut scoped, store, encryption, candidate).await?;
    scoped.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(reserved)
}

async fn reserve_in(
    db: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    encryption: &Encryption,
    candidate: &WakeCandidate,
) -> Result<Option<Uuid>, InferenceError> {
    if let Some(closed) = closed_waiting_evidence(
        db,
        encryption,
        candidate.room_id,
        candidate.submission_id,
        candidate.request_id,
    )
    .await?
    {
        let code = match closed.status() {
            InactiveStatus::Expired => "authorization_expired",
            InactiveStatus::Invalidated => "access",
        };
        fail_waiting_approval(
            db,
            closed.original(),
            closed.waiting_checkpoint(),
            closed.room_id(),
            closed.requester(),
            code,
            None,
        )
        .await?;
        return Ok(None);
    }
    let Some(parked) = prepare_resume(
        db,
        encryption,
        candidate.room_id,
        candidate.submission_id,
        candidate.request_id,
    )
    .await?
    else {
        return Ok(None);
    };
    // The sealed receipt binds this exact row under lock. A timeout or policy
    // invalidation can close the Deep wait, but only a human decision can
    // authorize a model continuation, even when it conveys a refusal.
    let (human_decision, expired): (bool, bool) = sqlx::query_as(
        "SELECT coalesce(status IN ('completed','denied') AND decision_source='human'
                         AND decided_at IS NOT NULL AND (expires_at IS NULL OR decided_at < expires_at),false),
                status='expired' OR coalesce(status IN ('approved','pending') AND expires_at <= clock_timestamp(),false)
         FROM public.service_action_authorizations WHERE id=$1 FOR SHARE",
    )
    .bind(candidate.request_id)
    .fetch_one(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if !human_decision {
        let code = if expired {
            "authorization_expired"
        } else {
            "access"
        };
        fail_waiting_approval(
            db,
            parked.original(),
            parked.waiting_checkpoint(),
            parked.room_id(),
            parked.requester(),
            code,
            None,
        )
        .await?;
        return Ok(None);
    }
    let (request, deadline_at) =
        match original_request(db, store, parked.original(), parked.requester()).await {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(None),
            Err(InferenceError::Deadline) => {
                fail_waiting_approval(
                    db,
                    parked.original(),
                    parked.waiting_checkpoint(),
                    parked.room_id(),
                    parked.requester(),
                    "timeout",
                    None,
                )
                .await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
    match admit_remaining_budget(db, parked.original(), &request).await {
        Ok(()) => {}
        Err(InferenceError::BudgetExhausted) => {
            fail_waiting_approval(
                db,
                parked.original(),
                parked.waiting_checkpoint(),
                parked.room_id(),
                parked.requester(),
                "quota",
                None,
            )
            .await?;
            return Ok(None);
        }
        Err(error) => return Err(error),
    }

    let mut next = parked.original().clone();
    next.lease_token = Uuid::new_v4();
    let sealed = parked.seal_running(encryption, &next)?;
    let updated = sqlx::query(
        "UPDATE public.deep_submissions d SET state = 'running', lease_token = $4,
             lease_until = clock_timestamp()+make_interval(secs=>$5::integer), encrypted_checkpoint = $6,
             inference_admission = jsonb_set(inference_admission, '{claim}', to_jsonb($4::uuid))
         FROM public.deep_sessions s
         WHERE d.id = $1 AND d.session_id = $2 AND d.session_id = s.id AND s.room_id = $8
           AND s.requester_user_id = $9 AND s.closed_at IS NULL AND s.driver_code = 'claude_embedded'
           AND s.target#>'{metadata,rust_native_text}' = 'true'::jsonb
           AND d.state = 'waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
           AND NOT d.stop_requested AND d.response_message_id IS NULL
           AND d.inference_admission->>'claim' = $3 AND d.encrypted_checkpoint = $7",
    )
    .bind(next.submission_id)
    .bind(next.session_id)
    .bind(parked.original().lease_token.to_string())
    .bind(next.lease_token)
    .bind(LEASE_SECONDS)
    .bind(sealed)
    .bind(parked.waiting_checkpoint())
    .bind(parked.room_id())
    .bind(parked.requester())
    .execute(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    let source = OriginClaim::Deep(next);
    // Recheck the new lease and dialogue after binding the certified
    // continuation. The scoped scheduler only sees this work after commit.
    let current = source.authorize(db, Some(encryption), None).await?;
    if current.room_id != parked.room_id() || current.requester_user_id != Some(parked.requester())
    {
        return Err(InferenceError::Forbidden);
    }
    persist_enqueue(
        db,
        store,
        source,
        &request,
        current,
        Some(RESUME_WORKER),
        deadline_at,
    )
    .await
    .map(Some)
}
