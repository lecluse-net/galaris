//! Commit a prepared direct Work command and its real Messenger acknowledgement.

use serde_json::json;
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        inference::contracts::InferenceError,
        inference::store::InferenceStore,
        messenger::{
            native_input::Target,
            native_reply::{Reply, ReplySource, publish_reply},
        },
        conversation::execution_port::work::{
            LaunchError,
            chat_admission::{PreparedChatWork, admit_prepared_in},
        },
    },
    core::crypto::Encryption,
};

pub(crate) mod admission;
mod preparation;
pub(crate) mod queue;
pub(crate) mod submit;
pub(crate) mod worker;
pub(super) const PREPARATION_WORKER: &str = preparation::PREPARATION_WORKER;
pub(super) const PREPARATION_PURPOSE: &str = preparation::PURPOSE;

pub(crate) fn parse_directive(
    source: &str,
    work_requested: bool,
) -> Option<(Option<crate::app::dispatch::Effort>, String)> {
    // The conversation dispatcher can request a future EXEC Work even
    // without an explicit @work marker. The turn itself is never planned.
    let requested = work_requested || crate::app::dispatch::requested_route(source).is_some();
    preparation::parse_directive(source, requested)
}

#[cfg(test)]
#[path = "tests/work_command/mod.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, Eq, PartialEq, FromRow)]
pub(crate) struct WorkReceipt {
    pub work_id: Uuid,
    pub link_id: Uuid,
    pub acknowledgement_id: Uuid,
}

/// This finalizer consumes a real, completed Work-objective inference. It is
/// separate from Chat text admission and cannot admit unprepared client input.
pub(crate) async fn settle_prepared_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    inference_id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<WorkReceipt, InferenceError> {
    let mut savepoint = db.begin().await.map_err(storage)?;
    let result = settle_locked(&mut savepoint, store, target, inference_id, encryption).await;
    if result.is_ok() {
        savepoint.commit().await.map_err(storage)?;
    } else {
        savepoint.rollback().await.map_err(storage)?;
    }
    result
}

async fn settle_locked(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    inference_id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<WorkReceipt, InferenceError> {
    let prepared = preparation::verified_in(db, store, target, inference_id).await?;
    if prepared.already_settled {
        return sqlx::query_as(
            "SELECT l.work_id,l.id AS link_id,o.message_id AS acknowledgement_id
             FROM public.conversation_work_links l
             JOIN public.work t ON t.id=l.work_id AND t.messenger_message_id=$3
             JOIN public.conversation_round_messages o ON o.round_id=l.round_id
               AND o.role='output' AND o.response_sequence=1 AND o.sequence=1
             JOIN public.messenger_messages ack ON ack.id=o.message_id
               AND ack.messenger_room_id=$4 AND ack.platform='internal'
               AND ack.direction='outbound' AND ack.status='accepted' AND ack.deleted_at IS NULL
               AND ack.remote_message_id='standalone-round:'||l.round_id::text
             WHERE l.round_id=$1 AND l.action_key=$2 AND t.agent_id=$5 AND t.requester_user_id=$6
               AND t.deleted_at IS NULL AND t.data->'conversation_round_id'=to_jsonb(l.round_id)
               AND t.data->>'conversation_action_key'=l.action_key
               AND (EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=t.id
                            AND a.worker_id=$8 AND a.data->>'native_chat_work_link'=l.id::text
                            AND a.data->'native_chat_work_role_id'=$7)
                    OR (t.lease_owner=$8 AND t.attempt_count=0 AND t.lease_token IS NULL
                        AND t.lease_expires_at IS NULL AND NOT EXISTS (
                            SELECT FROM public.work_attempts a WHERE a.work_id=t.id)
                        AND (t.status='CREATE' AND l.notification_state='IDLE'
                             OR t.status='ERROR' AND l.notification_work_attempt_count=0
                                AND (l.notification_state='SKIPPED' AND l.notification_message_id IS NULL
                                     OR l.notification_state='DELIVERED' AND EXISTS (
                                         SELECT FROM public.messenger_messages outcome
                                         WHERE outcome.id=l.notification_message_id
                                           AND outcome.messenger_room_id=$4 AND outcome.connection_id=ack.connection_id
                                           AND outcome.direction='outbound' AND outcome.platform='internal'
                                           AND outcome.status='accepted' AND outcome.deleted_at IS NULL
                                           AND outcome.remote_message_id='standalone-task:'||l.id::text||':0'
                                           AND outcome.metadata->'conversation_round_id'=to_jsonb(l.round_id)
                                           AND outcome.metadata->'conversation_work_link_id'=to_jsonb(l.id)
                                           AND outcome.metadata->'work_id'=to_jsonb(t.id)
                                           AND outcome.metadata->'work_attempt_count'='0'::jsonb)))))",
        )
        .bind(prepared.round_id)
        .bind(prepared.action_key)
        .bind(prepared.input_id)
        .bind(target.room_id)
        .bind(target.agent_id)
        .bind(target.requester)
        .bind(json!(prepared.role_id))
        .bind(crate::app::conversation::execution_port::work::chat_admission::OWNER)
        .fetch_optional(&mut **db)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden);
    }

    let link_id = Uuid::new_v4();
    let work_id = admit_prepared_in(
        db,
        store,
        target,
        PreparedChatWork {
            submission: None,
            external_target: prepared.external_target.as_ref(),
            input_id: prepared.input_id,
            round_id: prepared.round_id,
            link_id,
            action_key: &prepared.action_key,
            role_id: prepared.role_id,
            language: &prepared.language,
            source_text: &prepared.source_text,
            label: &prepared.label,
            context_html: &prepared.objective,
            effort: prepared.effort,
            reasoning_effort_override: prepared.reasoning_effort_override.as_deref(),
            preparation_cost: prepared.cost,
        },
        encryption,
    )
    .await
    .map_err(admission_error)?;
    let label = prepared.label.trim();
    let text = if prepared.language == "fr" {
        format!(
            "J’ai créé et lancé le travail « {label} ». Je publierai son résultat ici dès qu’il sera terminé."
        )
    } else {
        format!(
            "I created and started the Work “{label}”. I’ll post its result here when it finishes."
        )
    };
    let acknowledgement_id = publish_reply(
        db,
        Reply {
            room_id: target.room_id,
            agent_id: target.agent_id,
            anchor_id: prepared.input_id,
            text: &text,
            source: ReplySource::Round {
                id: prepared.round_id,
                contact_id: None,
            },
        },
    )
    .await?;
    let receipt = format!("Work admission completed: created=True, work=galaris://work/{work_id}");
    let mut arguments = json!({"objective":prepared.objective_hint,"auto_approve":false});
    if let Some(effort) = prepared.effort {
        arguments["forced_effort"] = json!(effort);
    }
    if let Some(route) = crate::app::dispatch::requested_route(&prepared.source_text) {
        arguments["forced_route"] = json!(route);
    }
    if let Some(reasoning) = &prepared.reasoning_effort_override {
        arguments["reasoning_effort_override"] = json!(reasoning);
    }
    let mut outcome = json!({
        "schema_version":"galaris.execution-result/v1","prompt":prepared.source_text,
        "system_prompt":"","execution_time":0,"result":text,"structured_output":null,
        "cost":0,"usage":{},"tools_used":["work_run"],"success":true,
        "disposition":"completed","failure":null,"authorization_requests":[],
        "messages":[{"type":"tool","tool_name":"work_run","success":true,"content":receipt,
                     "tool_arguments":arguments},
                    {"type":"text","content":text,"success":true}],
        "metadata":{"run_id":prepared.round_id,"conversation_round_id":prepared.round_id,
                    "agent_id":target.agent_id,"driver_code":"internal","deterministic_control":true},
    });
    if arguments.get("forced_route").is_some() {
        outcome["metadata"]["dispatch_result"] =
            super::routing::human_trace(&prepared.source_text, &prepared.language)?;
    }
    sqlx::query(
        "INSERT INTO public.conversation_round_messages
             (round_id,message_id,role,response_sequence,sequence)
         VALUES($1,$2,'output',1,1)",
    )
    .bind(prepared.round_id)
    .bind(acknowledgement_id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    let consumed = sqlx::query(
        "UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
         WHERE round_id=$1 AND message_id=$2 AND role='input' AND consumed_at IS NULL",
    )
    .bind(prepared.round_id)
    .bind(prepared.input_id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    let round = sqlx::query(
        "UPDATE public.conversation_rounds
         SET status='SUCCEEDED',delivery_state='DELIVERED',execution_result=$3,
             effect_started=true,effect_started_at=clock_timestamp(),finished_at=clock_timestamp(),
             lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
         WHERE id=$1 AND lease_token=$2 AND status IN ('PREPARING','RUNNING') AND NOT effect_started
           AND lease_expires_at>$4 AND lease_owner=$5 AND control_action IS NULL",
    )
    .bind(prepared.round_id)
    .bind(prepared.lease_token)
    .bind(outcome)
    .bind(prepared.completed_at)
    .bind(preparation::PREPARATION_WORKER)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    let attempt = sqlx::query(
        "UPDATE public.conversation_round_attempts SET status='SUCCESS',finished_at=clock_timestamp()
         WHERE id=$1 AND round_id=$2 AND lease_token=$3 AND status='CLAIMED' AND finished_at IS NULL",
    )
    .bind(prepared.attempt_id)
    .bind(prepared.round_id)
    .bind(prepared.lease_token)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    if [consumed, round, attempt]
        .iter()
        .any(|change| change.rows_affected() != 1)
    {
        return Err(InferenceError::Forbidden);
    }
    crate::core::websocket::notify(db, "topic.wake", None, serde_json::Value::Null)
        .await.map_err(storage)?;
    Ok(WorkReceipt {
        work_id,
        link_id,
        acknowledgement_id,
    })
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

fn admission_error(error: LaunchError) -> InferenceError {
    match error {
        LaunchError::Inference(error) => error,
        LaunchError::Forbidden | LaunchError::NotFound | LaunchError::Conflict => {
            InferenceError::Forbidden
        }
        LaunchError::InvalidInput | LaunchError::Unsupported => {
            InferenceError::InvalidRequest("The prepared Work is outside the native text scope.")
        }
        LaunchError::Storage(_) => InferenceError::Storage,
    }
}
