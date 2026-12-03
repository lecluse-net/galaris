//! Settle the one native Chat Ask lane while keeping both writes and its reply atomic.

use galaris_database::{Error, PgPool, Row, Settings, query, query_scalar};
use galaris_llm::standalone_conversation::tool as provider;
use galaris_messenger::standalone_room_write::{lock_target, stage_round_reply};
use galaris_params::ParameterEncryption;
use galaris_services::private_file_create_authorization::FingerprintKey;
use serde_json::json;

use crate::{chat_approved_task as approval, scheduler_storage as scheduler, standalone_events};
use approval::PROFILE;

use super::Tx;

const READY: &str = "((a.status='pending' AND a.expires_at<=clock_timestamp()) OR (
        a.status IN ('approved','denied','cancelled','expired','invalidated')
        AND a.wake_due_at<=clock_timestamp()))";
const LIVE: &str = "r.status='WAITING_APPROVAL' AND r.driver_code='internal'
    AND r.voice_session_id IS NULL AND NOT r.response_only AND r.delivery_state='PENDING'
    AND r.encrypted_checkpoint IS NOT NULL AND r.lease_owner IS NULL AND r.lease_token IS NULL
    AND r.lease_expires_at IS NULL AND r.control_action IS NULL
    AND r.requester_user_id=a.approver_user_id AND a.policy_name=$1 AND a.runtime='internal'
    AND a.source='mcp' AND a.capability_kind='tool' AND a.capability_name='task_run' AND a.mode='ask'";

struct Ticket {
    round: String,
    room: String,
    actor: i32,
    input: String,
    sealed: String,
    status: String,
    modeled: Option<approval::ModelOrigin>,
}

#[derive(Clone, Copy)]
pub(super) enum Scan {
    Due,
    Pending,
}

impl Scan {
    fn filter(self) -> &'static str {
        match self {
            Self::Due => READY,
            Self::Pending => "a.status='pending'",
        }
    }
}

async fn ticket(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    request: &str,
    scan: Scan,
) -> Result<Option<Ticket>, Error> {
    let filter = scan.filter();
    let sql = format!(
        "SELECT r.id::text, r.room_id::text, r.requester_user_id, r.encrypted_checkpoint, a.status
         FROM public.service_action_authorizations a
         JOIN public.conversation_rounds r ON a.context_key='round:'||r.id::text
         WHERE a.id=$2::text::uuid AND {LIVE} AND {filter}"
    );
    let Some(row) = query(&sql)
        .bind(PROFILE)
        .bind(request)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let round: String = row.try_get("id")?;
    let room: String = row.try_get("room_id")?;
    let actor: i32 = row.try_get("requester_user_id")?;
    let sealed: String = row.try_get("encrypted_checkpoint")?;
    let Some(bound) = approval::checkpoint_identity(encryption, &round, &room, actor, &sealed)
    else {
        return Ok(None);
    };
    if bound.request != request {
        return Ok(None);
    }
    Ok(Some(Ticket {
        round,
        room,
        actor,
        input: bound.input,
        sealed,
        status: row.try_get("status")?,
        modeled: bound.modeled,
    }))
}

pub(super) async fn drain(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
    cursor: &mut Option<String>,
    scan: Scan,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let filter = scan.filter();
    let sql = format!(
        "SELECT a.id::text FROM public.service_action_authorizations a
         JOIN public.conversation_rounds r ON a.context_key='round:'||r.id::text
         WHERE {LIVE} AND {filter} AND ($2::text IS NULL OR a.id>$2::text::uuid)
         ORDER BY a.id LIMIT 8"
    );
    let ids = query_scalar::<_, String>(&sql)
        .bind(PROFILE)
        .bind(cursor.as_deref())
        .fetch_all(pool)
        .await
        .map_err(db)?;
    let more = ids.len() == 8;
    for request in ids {
        *cursor = Some(request.clone());
        if let Err(error) = finish(pool, encryption, key, &request, scan).await {
            // Move past one failed settlement without excluding it on the next scan.
            eprintln!("Standalone Chat Task settlement failed: {}", db(error));
        }
    }
    if !more {
        *cursor = None;
    }
    Ok(())
}

async fn finish(
    pool: &PgPool,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
    request: &str,
    scan: Scan,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let Some(job) = ticket(&mut tx, encryption, request, scan).await? else {
        return Ok(());
    };
    match job.status.as_str() {
        "pending" if matches!(scan, Scan::Pending) => {
            match approval::verify_for_review(&mut tx, encryption, key, request).await? {
                approval::ReviewCheck::Busy => return Ok(()),
                approval::ReviewCheck::Verified(review)
                    if !matches!(review.status, approval::ReviewStatus::Expired) =>
                {
                    return Ok(());
                }
                _ => close_without_reply(&mut tx, &job, request, scan).await?,
            }
        }
        "approved" => match approval::execute_locked(&mut tx, encryption, key, request).await? {
            approval::ResultState::Settled(receipt) | approval::ResultState::Replayed(receipt) => {
                // The creating transaction must also own the reply. A failed
                // delivery rolls back the Task, its link and the consumed permit.
                deliver(&mut tx, &job, request, Some(&receipt.task_id)).await?;
            }
            approval::ResultState::Busy => return Ok(()),
            approval::ResultState::Unavailable => {
                close_without_reply(&mut tx, &job, request, scan).await?
            }
        },
        "denied" => match approval::verify_for_review(&mut tx, encryption, key, request).await? {
            approval::ReviewCheck::Verified(review)
                if matches!(review.status, approval::ReviewStatus::Denied) =>
            {
                deliver(&mut tx, &job, request, None).await?;
            }
            approval::ReviewCheck::Busy => return Ok(()),
            _ => close_without_reply(&mut tx, &job, request, scan).await?,
        },
        _ => close_without_reply(&mut tx, &job, request, scan).await?,
    }
    tx.commit().await
}

async fn close_without_reply(
    tx: &mut Tx<'_>,
    job: &Ticket,
    request: &str,
    scan: Scan,
) -> Result<(), Error> {
    // Same lock order as intake, review and settlement. A local marker is
    // never enough to retire an unrelated or already-terminal round.
    if query_scalar::<_, bool>(
        "SELECT true FROM public.messenger_rooms WHERE id=$1::text::uuid FOR NO KEY UPDATE",
    )
    .bind(&job.room)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Ok(());
    }
    let filter = scan.filter();
    let sql = format!(
        "SELECT a.status FROM public.conversation_rounds r JOIN public.service_action_authorizations a
           ON a.context_key='round:'||r.id::text
         WHERE a.id=$2::text::uuid AND r.id=$3::text::uuid AND r.encrypted_checkpoint=$4
           AND NOT r.effect_started AND {LIVE} AND {filter} FOR NO KEY UPDATE OF r FOR UPDATE OF a"
    );
    if query_scalar::<_, String>(&sql)
        .bind(PROFILE)
        .bind(request)
        .bind(&job.round)
        .bind(&job.sealed)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Ok(());
    }
    query("UPDATE public.service_action_authorizations SET
         status=CASE WHEN status IN ('pending','approved') THEN
             CASE WHEN expires_at<=clock_timestamp() THEN 'expired' ELSE 'invalidated' END ELSE status END,
         finished_at=coalesce(finished_at,clock_timestamp()),
         encrypted_arguments=NULL, notification_due_at=NULL, wake_due_at=NULL WHERE id=$1::text::uuid")
        .bind(request).execute(&mut **tx).await?;
    scheduler::finish_round(
        tx,
        &job.round,
        "ERROR_RESOLVED",
        scheduler::Finish {
            error: Some("The Chat Task authorization is no longer available."),
            delivery: Some("SKIPPED"),
            clear_checkpoint: true,
            ..Default::default()
        },
    )
    .await?;
    scheduler::consume_inputs(tx, &job.round).await
}

async fn deliver(
    tx: &mut Tx<'_>,
    job: &Ticket,
    request: &str,
    task: Option<&str>,
) -> Result<(), Error> {
    let error = || Error::Protocol("The native Chat Task reply lost its authorized source".into());
    // `execute_locked` or `verify_for_review` holds the scope, input and round
    // locks. The work queue's observational ticket can never authorize a reply.
    let target = lock_target(tx, job.actor, &job.room)
        .await?
        .filter(|t| t.active)
        .ok_or_else(error)?;
    let accounting = match &job.modeled {
        None => None,
        Some(origin) => {
            let provider::Receipt::Task(evidence, accounting) = provider::receipt(
                tx,
                &job.round,
                target.agent,
                job.actor,
                origin.model_id,
                provider::Stage::TaskProposal,
                approval::CAPABILITY,
            )
            .await?
            else {
                return Err(error());
            };
            if approval::ModelOrigin::receipt_witness(&evidence)? != origin.receipt_witness {
                return Err(error());
            }
            Some((evidence.ledger_id, accounting))
        }
    };
    let anchor = query(
        "SELECT m.remote_message_id, r.language FROM public.conversation_rounds r
         JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input'
         JOIN public.messenger_messages m ON m.id=l.message_id AND m.deleted_at IS NULL
         WHERE r.id=$1::text::uuid AND r.status='WAITING_APPROVAL' AND r.encrypted_checkpoint=$2
           AND r.room_id=$3::text::uuid AND r.requester_user_id=$4 AND m.id=$5::text::uuid
           AND r.effect_started=$6 AND m.requester_user_id=$4 AND m.messenger_room_id=r.room_id",
    )
    .bind(&job.round)
    .bind(&job.sealed)
    .bind(&job.room)
    .bind(job.actor)
    .bind(&job.input)
    .bind(task.is_some())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(error)?;
    let french = anchor.try_get::<&str, _>("language")?.split('-').next() == Some("fr");
    let text = match (task, french) {
        (Some(id), true) => format!("Tâche créée. galaris://task/{id}"),
        (Some(id), false) => format!("Task created. galaris://task/{id}"),
        (None, true) => "Demande refusée. Aucune tâche n’a été créée.".to_owned(),
        (None, false) => "Request declined. No task was created.".to_owned(),
    };
    stage_round_reply(
        tx,
        &target,
        &job.round,
        anchor.try_get("remote_message_id")?,
        &text,
    )
    .await?;
    let reply = scheduler::link_committed_reply(tx, &job.round, &job.room)
        .await?
        .ok_or_else(error)?;
    let mut result = json!({
        "schema_version":"galaris.execution-result/v1", "success":true, "result":text, "cost":0,
        "messages":[{"type":"text","content":text}],
        "metadata":{"driver_code":"internal","agent_id":target.agent,"conversation_round_id":job.round,
            "native_task_approval":request,"task_id":task},
    });
    if let Some((id, accounting)) = accounting {
        result["cost"] = json!(accounting.cost);
        result["usage"] = accounting.usage;
        result["metadata"]["llm_call_ids"] = json!([id]);
    }
    query(
        "UPDATE public.conversation_rounds SET execution_result=$2,first_text_at=clock_timestamp()
           WHERE id=$1::text::uuid",
    )
    .bind(&job.round)
    .bind(result)
    .execute(&mut **tx)
    .await?;
    query(
        "UPDATE public.service_action_authorizations SET wake_due_at=NULL,notification_due_at=NULL
           WHERE id=$1::text::uuid",
    )
    .bind(request)
    .execute(&mut **tx)
    .await?;
    scheduler::finish_round(
        tx,
        &job.round,
        "SUCCEEDED",
        scheduler::Finish {
            delivery: Some("DELIVERED"),
            clear_checkpoint: true,
            ..Default::default()
        },
    )
    .await?;
    scheduler::consume_inputs(tx, &job.round).await?;
    standalone_events::notify_message(tx, &job.room, &job.round, &reply, true).await
}
