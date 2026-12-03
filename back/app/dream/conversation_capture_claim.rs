//! Durable claim for the already-classified, single-input native text cohort.
//!
//! This is not a consumer. Only a worker that can prepare and apply the real
//! extraction should call it. Worker scheduling, foreground preemption,
//! Dream model/budget admission, and revalidating evidence at application
//! remain the consumer's responsibility.

use galaris_database::{Error, Postgres, Row, Transaction, query};
use serde_json::Value;

pub const MECHANISM: &str = "memory.extract_conversation_round";

pub struct CaptureScope<'a> {
    pub round_id: &'a str,
    pub owner_agent_id: i32,
}

pub struct LeasePolicy<'a> {
    pub worker: &'a str,
    pub seconds: i32,
    pub max_attempts: i32,
}

pub struct Claim {
    pub receipt_id: String,
    pub lease_token: String,
    pub subject_id: String,
    pub attempts: i32,
    pub prepared_payload: Option<Value>,
}

/// Claim at most one known round within the caller's short write transaction.
///
/// The caller commits the claim before inference. A failed or rolled-back
/// claim leaves no reservation. Already prepared or unverified successful
/// attempts retain their checkpoint so a fresh provider call is not required.
pub async fn claim_classified_text(
    db: &mut Transaction<'_, Postgres>,
    scope: CaptureScope<'_>,
    policy: LeasePolicy<'_>,
) -> Result<Option<Claim>, Error> {
    if policy.worker.trim().is_empty()
        || policy.worker.chars().count() > 200
        || !(60..=7200).contains(&policy.seconds)
        || !(1..=50).contains(&policy.max_attempts)
    {
        return Err(Error::Protocol("invalid Dream capture lease policy".into()));
    }

    query(CLAIM)
        .bind(scope.round_id)
        .bind(scope.owner_agent_id)
        .bind(policy.worker)
        .bind(policy.seconds)
        .bind(policy.max_attempts)
        .bind(MECHANISM)
        .try_map(|row| {
            Ok(Claim {
                receipt_id: row.try_get("receipt_id")?,
                lease_token: row.try_get("lease_token")?,
                subject_id: row.try_get("subject_id")?,
                attempts: row.try_get("attempts")?,
                prepared_payload: row.try_get("prepared_payload")?,
            })
        })
        .fetch_optional(&mut **db)
        .await
}

// The historical subject is the bare round UUID only when the input has no
// media revision. Do not claim a narrower, companion identity for media-bearing
// rounds. The recent-message window is the same five journal rows as the
// text extraction source, not a scan of all messages in the room.
const CLAIM: &str = "
WITH eligible AS MATERIALIZED (
    SELECT r.id
    FROM public.conversation_rounds r
    JOIN public.messenger_rooms room ON room.id = r.room_id
    JOIN public.connections c ON c.id = room.connection_id
    JOIN public.services service ON service.id = c.service_id AND service.code = 'chat'
    JOIN public.topics topic ON topic.id = r.topic_id AND topic.deleted_at IS NULL
    JOIN public.memory_items contact ON contact.id = r.contact_memory_item_id
         AND contact.deleted_at IS NULL AND contact.owner_agent_id = c.agent_id
         AND contact.source_managed AND contact.managed_source_kind = 'messenger_contact'
    JOIN public.memory_contact_identities identity ON identity.contact_item_id = contact.id
         AND identity.owner_agent_id = c.agent_id AND identity.identity_kind = 'galaris_user'
         AND identity.namespace = 'galaris' AND identity.galaris_user_id = r.requester_user_id
         AND identity.external_id = r.requester_user_id::text
    JOIN public.conversation_round_messages li ON li.round_id = r.id AND li.role = 'input'
         AND li.sequence = 1 AND li.consumed_at IS NOT NULL
    JOIN public.messenger_messages input ON input.id = li.message_id
         AND input.messenger_room_id = room.id AND input.connection_id = c.id
         AND input.platform = 'internal' AND input.direction = 'inbound'
         AND input.requester_user_id = r.requester_user_id
         AND input.deleted_at IS NULL AND length(trim(input.text)) > 0
         AND input.topic_id = topic.id AND input.contact_memory_item_id = contact.id
    JOIN public.conversation_round_messages lo ON lo.round_id = r.id AND lo.role = 'output'
         AND lo.response_sequence = 1 AND lo.sequence = 1
    JOIN public.messenger_messages output ON output.id = lo.message_id
         AND output.messenger_room_id = room.id AND output.connection_id = c.id
         AND output.platform = 'internal' AND output.direction = 'outbound'
         AND output.status IN ('accepted', 'sent') AND output.deleted_at IS NULL
         AND length(trim(output.text)) > 0
         AND output.topic_id = topic.id AND output.contact_memory_item_id = contact.id
         AND output.metadata->>'conversation_round_id' = r.id::text
         AND NOT (output.metadata ? 'conversation_output_pending')
    WHERE r.id = $1::text::uuid AND c.agent_id = $2 AND c.active
      AND r.status = 'SUCCEEDED' AND r.delivery_state = 'DELIVERED'
      AND r.driver_code = 'internal' AND r.voice_session_id IS NULL
      AND room.deleted_at IS NULL AND room.kind = 'direct' AND room.conversation_type = 'text'
      AND (SELECT count(*) FROM public.params WHERE name IN ('DREAM_ENABLED', 'MEMORY_CAPTURE_ENABLED')
           AND lower(btrim(value)) IN ('1', 'true', 't', 'y', 'yes', 'on')) = 2
      AND NOT EXISTS (
           SELECT FROM public.conversation_round_messages other
           WHERE other.round_id = r.id AND other.message_id NOT IN (input.id, output.id))
      AND NOT EXISTS (SELECT FROM public.conversation_task_links link WHERE link.round_id = r.id)
      AND NOT EXISTS (SELECT FROM public.conversation_process_links link WHERE link.round_id = r.id)
      AND NOT EXISTS (
           SELECT FROM (
               SELECT input.id, input.attachments, input.metadata
               UNION ALL SELECT output.id, output.attachments, output.metadata
               UNION ALL (
                   SELECT prior.id, prior.attachments, prior.metadata
                   FROM public.messenger_messages prior
                   WHERE prior.messenger_room_id = room.id
                     AND (prior.created_at, prior.id) < (input.created_at, input.id)
                     AND (length(trim(prior.text)) > 0 OR prior.metadata ? 'conversation_audio_transcripts')
                   ORDER BY prior.created_at DESC, prior.id DESC
                   LIMIT 5
               )
           ) source
           WHERE source.attachments <> '[]'::jsonb
              OR source.metadata ?| ARRAY['resource_uris', 'conversation_audio_transcripts']
              OR EXISTS (SELECT FROM public.messenger_message_files f WHERE f.message_id = source.id)
      )
    FOR UPDATE OF r SKIP LOCKED
),
existing AS MATERIALIZED (
    SELECT d.id, d.status = 'success' AS replay
    FROM public.dream_receipts d JOIN eligible e ON d.subject_id = e.id::text
    WHERE d.mechanism_key = $6 AND d.subject_kind = 'conversation_round'
      AND (
        (d.attempts < $5 AND (
           (d.status = 'retry' AND d.available_at <= statement_timestamp())
           OR (d.status = 'running' AND d.lease_expires_at <= statement_timestamp())
        ))
        OR (
           d.status = 'success'
           AND CASE WHEN jsonb_typeof(d.prepared_payload #> '{decision,operations}') = 'array'
               THEN jsonb_array_length(d.prepared_payload #> '{decision,operations}') ELSE 0 END > 0
           AND CASE WHEN jsonb_typeof(d.prepared_payload #> '{application,operations}') = 'array'
               THEN jsonb_array_length(d.prepared_payload #> '{application,operations}') ELSE -1 END
               <> jsonb_array_length(CASE
                      WHEN jsonb_typeof(d.prepared_payload #> '{decision,operations}') = 'array'
                      THEN d.prepared_payload #> '{decision,operations}' ELSE '[]'::jsonb END)
        )
      )
    FOR UPDATE OF d SKIP LOCKED
),
renewed AS (
    UPDATE public.dream_receipts d
    SET status = 'running', attempts = CASE WHEN e.replay THEN 1 ELSE d.attempts + 1 END,
        result_count = CASE WHEN e.replay THEN 0 ELSE d.result_count END,
        lease_token = gen_random_uuid(), lease_owner = $3,
        lease_expires_at = statement_timestamp() + $4::integer * interval '1 second',
        last_error = NULL, updated_at = statement_timestamp()
    FROM existing e WHERE d.id = e.id
    RETURNING d.id::text AS receipt_id, d.lease_token::text AS lease_token,
              d.subject_id, d.attempts, d.prepared_payload
),
fresh AS (
    INSERT INTO public.dream_receipts
        (id, mechanism_key, subject_kind, subject_id, status, attempts, available_at,
         lease_token, lease_owner, lease_expires_at)
    SELECT gen_random_uuid(), $6, 'conversation_round', e.id::text, 'running', 1,
           statement_timestamp(), gen_random_uuid(), $3,
           statement_timestamp() + $4::integer * interval '1 second'
    FROM eligible e
    WHERE NOT EXISTS (SELECT FROM public.dream_receipts d WHERE d.mechanism_key = $6
                      AND d.subject_kind = 'conversation_round' AND d.subject_id = e.id::text)
    ON CONFLICT ON CONSTRAINT uq_dream_receipt_subject DO NOTHING
    RETURNING id::text AS receipt_id, lease_token::text AS lease_token, subject_id, attempts, prepared_payload
)
SELECT * FROM renewed
UNION ALL SELECT * FROM fresh";

#[cfg(test)]
#[path = "conversation_capture_claim_tests.rs"]
mod postgres_tests;
