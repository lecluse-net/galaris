//! A direct Work can publish to its requester's existing personal Chat. The
//! room grant and the effect receipt are checked on either side of the send.
use super::Tx;
#[cfg(target_os = "linux")]
pub(crate) mod files;
use crate::app::{
    harness::contracts::InferenceError,
    messenger::{
        native_input,
        native_reply::{self, Reply, ReplySource},
    },
};
use serde_json::Value;
use uuid::Uuid;
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Use one existing private Chat and a nonempty safe message.");

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    room_id: String,
    message: String,
}

pub(crate) struct Send {
    pub agent: i32,
    pub requester: i32,
    pub connection: i32,
    pub operation: Uuid,
    pub work: Uuid,
    pub attempt: Uuid,
}

impl Send {
    pub(crate) async fn deliver(
        self,
        tx: &mut Tx<'_>,
        args: Value,
        verify_only: bool,
    ) -> Result<(), InferenceError> {
        let args: Arguments = serde_json::from_value(args).map_err(|_| INVALID)?;
        self.publish(tx, args, verify_only).await.map(|_| ())
    }

    async fn publish(
        &self,
        tx: &mut Tx<'_>,
        args: Arguments,
        verify_only: bool,
    ) -> Result<(native_input::Target, Uuid), InferenceError> {
        let text = args.message.trim();
        let locator = args.room_id.trim();
        if locator.is_empty()
            || locator.len() > 512
            || locator.contains('\0')
            || text.is_empty()
            || text.contains('\0')
            || text.len() > 65536
            || !crate::core::editorial::safe_text(text)
        {
            return Err(INVALID);
        }
        let rooms=sqlx::query_scalar::<_,Uuid>("SELECT r.id FROM public.messenger_rooms r
            WHERE r.connection_id=$1 AND r.deleted_at IS NULL AND (r.external_id=$2 OR r.id::text=$2)
            ORDER BY r.id LIMIT 2 FOR NO KEY UPDATE")
            .bind(self.connection).bind(locator).fetch_all(&mut **tx).await.map_err(|_|STORAGE)?;
        let [id] = rooms.as_slice() else {
            // No unique room on this connection. Nothing was published.
            return Err(INVALID);
        };
        // The locator lookup already holds FOR NO KEY UPDATE on this room.
        let target = native_input::text_target(tx, *id, self.requester)
            .await?
            .filter(|t| {
                t.connection_id == self.connection
                    && t.agent_id == self.agent
            })
            .ok_or(DENIED)?;
        if !native_input::channel_enabled(tx)
            .await
            .map_err(|_| STORAGE)?
            || !native_input::target_enabled(tx, &target)
                .await
                .map_err(|_| STORAGE)?
        {
            return Err(DENIED);
        }
        let message = native_reply::publish_tool(
            tx,
            Reply {
                room_id: *id,
                agent_id: self.agent,
                anchor_id: self.operation,
                text,
                source: ReplySource::Tool {
                    work: self.work,
                    attempt: self.attempt,
                    operation: self.operation,
                },
            },
            &target,
            verify_only,
        )
        .await?;
        Ok((target, message))
    }
}

/// A terminal fallback is redundant only when the exact accepted message
/// also has a completed tool call from the same execution attempt.
pub(crate) async fn delivered(
    tx: &mut Tx<'_>,
    target: &native_input::Target,
    work: Uuid,
    attempt: Uuid,
    text: &str,
) -> Result<bool, InferenceError> {
    if text.trim().is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM public.messenger_messages m
        JOIN public.llm_calls c ON c.work_id=$1 AND c.work_attempt_id=$2 AND c.agent_id=$3
           AND c.deleted_at IS NULL AND c.status='completed' AND c.finish_reason='tool_calls'
        WHERE m.messenger_room_id=$4 AND m.connection_id=$5 AND m.service_id=$6
           AND m.sender_messenger_user_id=$7 AND m.messenger_user_id=$8 AND m.text=$9
           AND m.direction='outbound' AND m.platform='internal' AND m.status='accepted' AND m.deleted_at IS NULL
           AND m.metadata->'work_id'=to_jsonb($1::uuid) AND m.metadata->'work_attempt_id'=to_jsonb($2::uuid)
           AND m.remote_message_id='standalone-tool:'||(m.metadata->>'native_messenger_tool')
           AND EXISTS (SELECT FROM jsonb_array_elements(CASE WHEN jsonb_typeof(c.tool_calls)='array'
               THEN c.tool_calls ELSE '[]' END) receipt
               WHERE receipt->'id'=m.metadata->'native_messenger_tool' AND receipt->>'status'='completed'
                AND receipt->>'name' IN ('messenger_room_send_message','messenger_send_message_to_user'))
           FOR SHARE OF m,c)")
        .bind(work).bind(attempt).bind(target.agent_id).bind(target.room_id).bind(target.connection_id)
        .bind(target.service_id).bind(target.agent_identity).bind(target.sender_id).bind(text.trim())
        .fetch_one(&mut **tx).await.map_err(|_|STORAGE)
}
