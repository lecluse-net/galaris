//! Delivery of the empty-catalogue Topic proposal to its original Chat owner.
//! Dream owns the locked source, prepared payload, and completion transaction.

use galaris_database::{Error, Postgres, Transaction, query, query_scalar};
use serde_json::{Value, json};

use super::standalone_room_write::Target;

const KIND: &str = "topic_creation_approval";

pub struct Prompt<'a> {
    pub receipt: &'a str,
    pub lease: &'a str,
    pub source: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub language: &'a str,
    pub create_label: &'a str,
    pub reject_label: &'a str,
    pub payload: &'a Value,
}

pub struct Delivery {
    pub choice: String,
    pub message: String,
}

/// Stage the choice and its outbound message in the same transaction. The
/// caller must hold live Chat authorization, the canonical room lock and
/// Dream's current lease, and finish that exact lease before it commits.
pub async fn stage(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
    draft: Prompt<'_>,
    render: impl FnOnce(&str) -> String,
) -> Result<Option<Delivery>, Error> {
    if !target.active || target.room_topic.is_some() {
        return Ok(None);
    }
    let anchor: Option<String> = query_scalar(
        "SELECT m.remote_message_id
           FROM public.messenger_messages m
           JOIN public.dream_receipts d ON d.subject_id=m.id::text
          WHERE m.id=$1::text::uuid AND m.messenger_room_id=$2::text::uuid AND m.requester_user_id=$3
            AND m.connection_id=$4 AND m.service_id=$5 AND m.sender_messenger_user_id=$6::text::uuid
            AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
            AND m.topic_id IS NULL AND NOT m.topic_overridden AND m.deleted_at IS NULL
            AND nullif(m.remote_message_id,'') IS NOT NULL
            AND d.id=$7::text::uuid AND d.lease_token=$8::text::uuid AND d.lease_expires_at>clock_timestamp()
            AND d.status='running' AND d.mechanism_key='topic.classify_message' AND d.subject_kind='message'
            AND d.prepared_payload=$9::jsonb
            AND NOT EXISTS (SELECT 1 FROM public.messenger_interactions pending
               WHERE pending.room_id=$2 AND pending.connection_id=$4 AND pending.kind=$10
                 AND (pending.status='PROCESSING' OR (pending.status='PENDING' AND pending.expires_at>clock_timestamp())))
          FOR NO KEY UPDATE OF m,d",
    )
    .bind(draft.source)
    .bind(&target.room)
    .bind(target.requester)
    .bind(target.connection)
    .bind(target.service)
    .bind(&target.human_id)
    .bind(draft.receipt)
    .bind(draft.lease)
    .bind(draft.payload)
    .bind(KIND)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(anchor) = anchor else {
        return Ok(None);
    };
    let key = format!("topic-approval:{}", draft.receipt);
    let exists: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.messenger_interactions
          WHERE kind=$1 AND metadata->>'idempotency_key'=$2)",
    )
    .bind(KIND)
    .bind(&key)
    .fetch_one(&mut **tx)
    .await?;
    if exists {
        return Err(Error::Protocol(
            "Topic proposal already has a Messenger delivery".into(),
        ));
    }
    let reference: String =
        query_scalar("SELECT upper(substring(replace(gen_random_uuid()::text,'-','') for 8))")
            .fetch_one(&mut **tx)
            .await?;
    let message: String = query_scalar(
        "INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,messenger_user_id,
           sender_messenger_user_id,room_id,user_id,text,reply_to,status,metadata)
         VALUES(gen_random_uuid(),$1,$2,'internal',$3,'outbound',$4::text::uuid,$5::text::uuid,
                $6::text::uuid,$7,$8,$9,$10,'accepted',$11) RETURNING id::text",
    )
    .bind(target.connection)
    .bind(target.service)
    .bind(format!("{key}:prompt"))
    .bind(&target.room)
    .bind(&target.human_id)
    .bind(&target.recipient_id)
    .bind(&target.room_locator)
    .bind(&target.human_external)
    .bind(render(&reference))
    .bind(anchor)
    .bind(json!({
        "sender_id":target.recipient_external,"sender_display_name":target.recipient_name,
        "sender_agent_id":target.agent,"sender_is_ai":true,"sender_profile":{},
        "recipient_id":target.human_external,"recipient_display_name":target.human_name,
        "recipient_agent_id":null,"recipient_is_ai":false,
    }))
    .fetch_one(&mut **tx)
    .await?;
    let choice: String = query_scalar(
        "INSERT INTO public.messenger_interactions
          (id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,title,body,options,metadata,prompt_message_id,expires_at)
         VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
                clock_timestamp()+interval '7 days') RETURNING id::text",
    )
    .bind(&reference)
    .bind(KIND)
    .bind(target.agent)
    .bind(target.connection)
    .bind(target.service)
    .bind(&target.room)
    .bind(&target.human_external)
    .bind(draft.title)
    .bind(draft.body)
    .bind(json!([
        {"id":"create","label":draft.create_label,"aliases":["create","créer","creer","approve","approuver"]},
        {"id":"reject","label":draft.reject_label,"aliases":["reject","refuser","deny","non","no"]},
    ]))
    .bind(json!({
        "subject_kind":"message","subject_id":draft.source,"topic_payload":draft.payload,
        "language":draft.language,"interpretation_required":false,"idempotency_key":key,
    }))
    .bind(&message)
    .fetch_one(&mut **tx)
    .await?;
    query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1::text::uuid")
        .bind(&target.room)
        .execute(&mut **tx)
        .await?;
    super::standalone_choices::notify(tx, "prompt", &target.room, &choice, &message).await?;
    Ok(Some(Delivery { choice, message }))
}
