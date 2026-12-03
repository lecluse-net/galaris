//! Deliver the native HTTP recovery receipt to one exact local provider slot.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::Deserialize;
use serde_json::Value;

use crate::native_call_recovery::Authority;

use super::{Claim, RequesterPolicy, Tx, WORKER, authority, provider, violation};

#[derive(Deserialize)]
struct Command {
    run_id: String,
    request_id: String,
    version: i64,
}

/// Opaque evidence returned by the receipt read. The worker must revalidate
/// its Task, command authority and ledger under the same transaction before
/// releasing local I/O and acknowledging this command.
pub struct Pending {
    command: Command,
    proof: Option<Value>,
}

pub async fn pending(db: &mut PgConnection, claim: &Claim) -> Result<Option<Pending>, Error> {
    if !claim.can_interrupt {
        return Ok(None);
    }
    let row = query(
        "SELECT a.data->'call_recovery' AS command, a.data->'call_recovery_authority' AS proof
           FROM public.task_attempts a
          WHERE a.id=$1::text::uuid AND a.lease_token=$2::text::uuid AND a.task_id=$3::text::uuid
            AND a.worker_id=$4 AND a.status='CLAIMED' AND a.finished_at IS NULL
            AND a.data->'call_recovery'->>'state'='requested'
            AND a.data->'call_recovery'->>'run_id'=$5",
    ).bind(&claim.attempt).bind(&claim.lease).bind(&claim.task).bind(WORKER).bind(&claim.run)
        .fetch_optional(db).await?;
    let Some(row) = row else { return Ok(None) };
    let command = serde_json::from_value(row.try_get("command")?)
        .map_err(|_| violation("invalid standalone Task recovery command"))?;
    Ok(Some(Pending { command, proof: row.try_get("proof")? }))
}

async fn settle(tx: &mut Tx<'_>, claim: &Claim, request: &Pending, state: &str) -> Result<(), Error> {
    let written = query(
        "UPDATE public.task_attempts a SET data=jsonb_set(a.data,'{call_recovery,state}',to_jsonb($6::text))
          WHERE a.id=$1::text::uuid AND a.lease_token=$2::text::uuid AND a.task_id=$3::text::uuid
            AND a.status='CLAIMED' AND a.finished_at IS NULL
            AND a.data#>>'{call_recovery,run_id}'=$4
            AND a.data#>>'{call_recovery,request_id}'=$5
            AND a.data#>'{call_recovery,version}'=to_jsonb($7::bigint)
            AND a.data#>>'{call_recovery,state}'='requested'
            AND a.data->'call_recovery_authority' IS NOT DISTINCT FROM $8",
    ).bind(&claim.attempt).bind(&claim.lease).bind(&claim.task).bind(&request.command.run_id)
        .bind(&request.command.request_id).bind(state).bind(request.command.version).bind(&request.proof)
        .execute(&mut **tx).await?;
    if written.rows_affected() != 1 {
        return Err(violation("the standalone Task recovery receipt lost its fence"));
    }
    Ok(())
}

pub(super) async fn refuse_pending(tx: &mut Tx<'_>, claim: &Claim) -> Result<(), Error> {
    if let Some(request) = pending(tx, claim).await? {
        settle(tx, claim, &request, "refused").await?;
    }
    Ok(())
}

pub async fn live_interrupt<P: RequesterPolicy>(
    tx: &mut Tx<'_>, claim: &Claim, requested: &Pending,
) -> Result<bool, Error> {
    let proof: Option<Authority> = requested.proof.clone()
        .and_then(|value| serde_json::from_value(value).ok());
    // Revalidate credential and live grants before locking Task then attempt.
    // The accepted decision belongs to exactly this lease and human command.
    let allowed = if let Some(proof) = proof.filter(|proof: &Authority| {
        proof.lease_token == claim.lease && proof.run_id == claim.run
            && proof.request_id == requested.command.request_id && proof.version == requested.command.version
            && (proof.user_id == claim.requester || proof.global)
    }) {
        P::allow_recovery(tx, &proof).await? && P::allow(tx, claim.requester).await?
    } else {
        false
    };
    if authority(tx, claim).await?.is_none() {
        return Ok(false);
    }
    let Some(current) = pending(tx, claim).await? else { return Ok(false) };
    if current.command.run_id != requested.command.run_id
        || current.command.request_id != requested.command.request_id
        || current.command.version != requested.command.version || current.proof != requested.proof
    {
        return Ok(false);
    }
    if allowed && matches!(provider::receipt(tx, &claim.slot(), claim.model).await?, provider::State::Running) {
        return Ok(true);
    }
    settle(tx, claim, requested, "refused").await?;
    Ok(false)
}

/// This check is after the local transport is dropped and the bound physical
/// ledger is settled in the caller's still-uncommitted transaction.
pub async fn accept_interrupt(tx: &mut Tx<'_>, claim: &Claim, requested: &Pending) -> Result<(), Error> {
    if !matches!(provider::receipt(tx, &claim.slot(), claim.model).await?, provider::State::Interrupted { .. }) {
        return Err(violation("standalone Task interruption lacks its physical receipt"));
    }
    settle(tx, claim, requested, "accepted").await
}

pub(super) async fn was_interrupted(tx: &mut Tx<'_>, claim: &Claim) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.task_attempts
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND task_id=$3::text::uuid
           AND data#>>'{call_recovery,run_id}'=$4 AND data#>>'{call_recovery,state}'='accepted')",
    ).bind(&claim.attempt).bind(&claim.lease).bind(&claim.task).bind(&claim.run)
        .fetch_one(&mut **tx).await
}
