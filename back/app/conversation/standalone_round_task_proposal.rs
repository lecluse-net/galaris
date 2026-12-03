//! A single durable provider proposal for the local Task Ask. This worker
//! never dispatches that Task. The existing human review and settlement own
//! the only path that can subsequently consume the consent.

use galaris_database::{PgPool, PgRow, Row, Settings, query_scalar};
use galaris_llm::standalone_conversation::{Slot, tool as provider};
use galaris_llm::standalone_responses::Completed;
use galaris_params::ParameterEncryption;
use galaris_services::private_file_create_authorization::FingerprintKey;
use serde_json::{Value, json};

use super::{
    CAPACITY_WAIT, Claim, ConversationAuthorization, Error, LEASE_SECONDS, LOST_SCOPE, POLL,
    Receipt, Tx, UNUSABLE, apply_requested_control, context_for_tools, decorate_bounded, deliver,
    finish_error, normal, owned, scheduler, supersede_if_needed, target, wire,
};
use crate::chat_approved_task::CAPABILITY;
use crate::chat_task_proposal::{self, Admission};
use crate::turn_admission::{bind_task_proposal_round, debit_task_proposal_round};

const STAGE: provider::Stage = provider::Stage::TaskProposal;

fn definition() -> Value {
    json!({"name":"task_run","description":"Propose one new background Task for the current agent. Requires a separate human approval. Does not create, amend, replace or delegate a Task.",
        "inputSchema":{"type":"object","properties":{
            "label":{"type":"string","maxLength":120},
            "objective":{"type":"string","maxLength":2007,"description":"One plain HTML paragraph, with no links or resource references"}},
            "required":["label","objective"],"additionalProperties":false}})
}

async fn activate(
    tx: &mut Tx<'_>,
    claim: &Claim,
    expected: &normal::Binding,
) -> Result<Option<String>, Error> {
    let activated = query_scalar::<_, bool>(
        "UPDATE public.conversation_rounds SET status='RUNNING'
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='CLAIMED'
          AND lease_expires_at>clock_timestamp() RETURNING true",
    )
    .bind(&claim.id)
    .bind(&claim.lease)
    .fetch_optional(&mut **tx)
    .await?
    .is_some();
    if activated {
        bind_task_proposal_round(
            tx,
            &claim.id,
            &claim.lease,
            expected.model_id,
            &expected.model_code,
        )
        .await
    } else {
        query_scalar("SELECT id::text FROM public.conversation_round_attempts WHERE round_id=$1::text::uuid
            AND lease_token=$2::text::uuid AND status='CLAIMED' AND finished_at IS NULL
            AND inference_admission->'request_limit'='1'::jsonb AND inference_admission->'tool_call_limit'='1'::jsonb")
            .bind(&claim.id).bind(&claim.lease).fetch_optional(&mut **tx).await
    }
}

async fn has_admission(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    // If a former physical slot disappeared, an admitted attempt is still a
    // witness that the request might have left the host. Do not retry it.
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_round_attempts
        WHERE round_id=$1::text::uuid AND inference_admission IS NOT NULL)",
    )
    .bind(round)
    .fetch_one(&mut **tx)
    .await
}

pub(super) async fn run(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    approval_key: &FingerprintKey,
    claim: &Claim,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let expected = claim
        .normal
        .as_ref()
        .ok_or("Missing Conversation Task admission")?;
    let scope = expected
        .task
        .as_ref()
        .ok_or("Missing Conversation Task scope")?;
    let mut until = tokio::time::Instant::now() + CAPACITY_WAIT;
    loop {
        let mut tx = pool.begin().await.map_err(db)?;
        let current = target(&mut tx, claim.requester, &claim.room)
            .await
            .map_err(db)?;
        if !owned(&mut tx, claim).await.map_err(db)? {
            return Ok(());
        }
        if apply_requested_control(&mut tx, claim).await.map_err(db)?
            || supersede_if_needed(&mut tx, claim).await.map_err(db)?
        {
            return tx.commit().await.map_err(db);
        }
        let context = match current.filter(|target| target.agent == claim.agent) {
            Some(target) => context_for_tools(&mut tx, &claim.id, target, false, true)
                .await
                .map_err(db)?,
            None => None,
        };
        let Some(mut context) = context else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        match normal::prove(&mut tx, &context, None, Some(scope.role_id))
            .await
            .map_err(db)?
        {
            normal::Proof::Qualified(current) if &current == expected => {}
            normal::Proof::Busy if tokio::time::Instant::now() < until => {
                tx.rollback().await.map_err(db)?;
                tokio::time::sleep(POLL).await;
                continue;
            }
            _ => {
                finish_error(&mut tx, &claim.id, LOST_SCOPE)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        }
        if !decorate_bounded(&mut tx, &mut context).await.map_err(db)?
            || !chat_task_proposal::verified_input(&mut tx, &claim.id, &context.target)
                .await
                .map_err(db)?
                .is_some_and(|origin| origin.source == context.prompt)
            || provider::task_has_foreign_calls(&mut tx, &claim.id)
                .await
                .map_err(db)?
        {
            finish_error(&mut tx, &claim.id, LOST_SCOPE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        }
        let Some(model) = wire::model(&mut tx, context.profile, true)
            .await
            .map_err(db)?
            .filter(|model| expected.matches(model))
        else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        let receipt = provider::receipt(
            &mut tx,
            &claim.id,
            claim.agent,
            claim.requester,
            model.id,
            STAGE,
            CAPABILITY,
        )
        .await
        .map_err(db)?;
        if matches!(receipt, provider::Receipt::Running) {
            provider::record(&mut tx, settings, &claim.id, STAGE, Completed::ambiguous()).await?;
            finish_error(&mut tx, &claim.id, UNUSABLE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        }
        if matches!(receipt, provider::Receipt::Absent)
            && has_admission(&mut tx, &claim.id).await.map_err(db)?
        {
            finish_error(&mut tx, &claim.id, UNUSABLE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        }
        let Some(attempt) = activate(&mut tx, claim, expected).await.map_err(db)? else {
            return Err("The Conversation Task proposal lost its attempt".into());
        };
        match receipt {
            provider::Receipt::Absent => {
                if scheduler::renew_round(&mut tx, &claim.id, &claim.lease, LEASE_SECONDS)
                    .await
                    .map_err(db)?["state"]
                    != "running"
                {
                    tx.rollback().await.map_err(db)?;
                    return Ok(());
                }
                let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
                    finish_error(&mut tx, &claim.id, LOST_SCOPE)
                        .await
                        .map_err(db)?;
                    return tx.commit().await.map_err(db);
                };
                let slot = Slot {
                    round: &claim.id,
                    attempt: &attempt,
                    agent: claim.agent,
                };
                let submission = provider::reserve::<ConversationAuthorization>(
                    &mut tx,
                    slot,
                    model,
                    &key,
                    context.history,
                    &context.prompt,
                    &context.instructions,
                    STAGE,
                    Some(&definition()),
                )
                .await
                .map_err(db)?;
                let submission = match submission {
                    Ok(submission) => submission,
                    Err(reason) if reason == "saturated" && tokio::time::Instant::now() < until => {
                        tx.rollback().await.map_err(db)?;
                        tokio::time::sleep(POLL).await;
                        continue;
                    }
                    Err(_) => {
                        finish_error(&mut tx, &claim.id, UNUSABLE)
                            .await
                            .map_err(db)?;
                        return tx.commit().await.map_err(db);
                    }
                };
                // Commit the physical reservation before sending. A lost
                // commit acknowledgement can never authorize a second POST.
                tx.commit().await.map_err(db)?;
                let response = submission.send().await;
                let mut tx = pool.begin().await.map_err(db)?;
                provider::record(&mut tx, settings, &claim.id, STAGE, response).await?;
                tx.commit().await.map_err(db)?;
                until = tokio::time::Instant::now() + CAPACITY_WAIT;
            }
            provider::Receipt::Task(receipt, _) => {
                let same_transcript = query_scalar::<_, bool>(
                    "SELECT request_messages=$2::jsonb
                    FROM public.llm_calls WHERE id=$1::text::uuid",
                )
                .bind(&receipt.ledger_id)
                .bind(&context.history)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
                if !same_transcript
                    || !debit_task_proposal_round(&mut tx, &claim.id, &claim.lease)
                        .await
                        .map_err(db)?
                {
                    finish_error(&mut tx, &claim.id, LOST_SCOPE)
                        .await
                        .map_err(db)?;
                    return tx.commit().await.map_err(db);
                }
                match chat_task_proposal::admit_modeled(
                    &mut tx,
                    &context.target,
                    &claim.id,
                    &claim.lease,
                    scope.role_id,
                    (
                        scope.tool.service_id,
                        scope.tool.connection_id,
                        scope.account_witness,
                        scope.authorization_version,
                    ),
                    (model.id, scope.model_witness),
                    &receipt,
                    encryption,
                    approval_key,
                )
                .await
                .map_err(db)?
                {
                    Admission::Admitted => return tx.commit().await.map_err(db),
                    Admission::Busy if tokio::time::Instant::now() < until => {
                        tx.rollback().await.map_err(db)?;
                        tokio::time::sleep(POLL).await;
                        continue;
                    }
                    _ => {
                        finish_error(&mut tx, &claim.id, LOST_SCOPE)
                            .await
                            .map_err(db)?;
                        return tx.commit().await.map_err(db);
                    }
                }
            }
            provider::Receipt::Text {
                text,
                prompt,
                instructions,
                accounting,
            } => {
                deliver(
                    &mut tx,
                    claim,
                    context,
                    Receipt::Complete {
                        text,
                        prompt,
                        instructions,
                        cost: accounting.cost,
                        usage: accounting.usage,
                        image: None,
                    },
                )
                .await
                .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            _ => {
                finish_error(&mut tx, &claim.id, UNUSABLE)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        }
    }
}

pub(super) async fn recover(
    tx: &mut Tx<'_>,
    settings: &Settings,
    row: &PgRow,
    round: &str,
    agent: i32,
    requester: Option<i32>,
    expected: &normal::Binding,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let Some(requester) = requester else {
        return finish_error(tx, round, LOST_SCOPE).await.map_err(db);
    };
    if row.try_get::<bool, _>("has_checkpoint").map_err(db)?
        || row.try_get::<bool, _>("effect_started").map_err(db)?
        || provider::task_has_foreign_calls(tx, round)
            .await
            .map_err(db)?
    {
        return finish_error(tx, round, UNUSABLE).await.map_err(db);
    }
    match provider::receipt(
        tx,
        round,
        agent,
        requester,
        expected.model_id,
        STAGE,
        CAPABILITY,
    )
    .await
    .map_err(db)?
    {
        provider::Receipt::Running => {
            provider::record(tx, settings, round, STAGE, Completed::ambiguous()).await?;
            finish_error(tx, round, UNUSABLE).await.map_err(db)
        }
        provider::Receipt::Task(..) | provider::Receipt::Text { .. } => {
            scheduler::recover_round(tx, None, row, true)
                .await
                .map_err(db)?;
            Ok(())
        }
        provider::Receipt::Absent if !has_admission(tx, round).await.map_err(db)? => {
            scheduler::recover_round(tx, None, row, true)
                .await
                .map_err(db)?;
            Ok(())
        }
        _ => finish_error(tx, round, UNUSABLE).await.map_err(db),
    }
}
