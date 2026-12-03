//! Canonical journal operations for a native owner posting in a direct text room.

use galaris_database::{Acquire, Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_memory::messenger_contact_projection::{self, Observation};
use serde_json::{Value, json};

use crate::standalone_room_read::{Message, Viewer, project_messages};

type Tx<'a> = Transaction<'a, Postgres>;

pub struct Target {
    pub room: String,
    pub agent: i32,
    pub requester: i32,
    pub room_topic: Option<String>,
    pub connection: i32,
    pub service: i32,
    pub room_locator: String,
    pub human_id: String,
    pub human_external: String,
    pub human_name: String,
    pub recipient_id: String,
    pub recipient_external: String,
    pub recipient_name: String,
    pub active: bool,
}

/// Recheck the live dialogue of an owner action that outlives its HTTP
/// request. The caller supplies only the selected role's live global grant.
pub async fn lock_owner_dialogue(db: &mut Tx<'_>, target: &Target, role_all: bool) -> Result<bool, Error> {
    galaris_agent::dialogue::lock_human_dialogue_for_choice(db, target.agent, target.requester, role_all).await
}

/// Lock the authoritative room and identities before testing or submitting a
/// message. Scope always comes from these rows, never from the client payload.
pub async fn lock_target(db: &mut Tx<'_>, human: i32, room: &str) -> Result<Option<Target>, Error> {
    let target = query(
        "SELECT r.id::text, r.external_id AS locator, r.topic_id::text, c.id AS connection,
                c.agent_id, s.id AS service, person.id::text AS human_id,
                person.external_id AS human_external, person.display_name AS human_name,
                recipient.id::text AS recipient_id, recipient.external_id AS recipient_external,
                recipient.display_name AS recipient_name
           FROM public.messenger_rooms r
           JOIN public.connections c ON c.id=r.connection_id
           JOIN public.services s ON s.id=c.service_id AND s.code='chat'
           JOIN public.messenger_room_users member ON member.room_id=r.id AND member.role='owner'
           JOIN public.messenger_users person ON person.id=member.user_id
                AND person.service_id=s.id AND person.external_id='user:' || $1::int::text
                AND person.galaris_user_id=$1 AND NOT person.is_ai AND person.deleted_at IS NULL
           JOIN public.messenger_users recipient ON recipient.service_id=s.id
                AND recipient.is_ai AND recipient.agent_id=c.agent_id AND recipient.deleted_at IS NULL
           JOIN public.messenger_room_users ai ON ai.room_id=r.id AND ai.user_id=recipient.id
          WHERE r.id=$2::text::uuid AND r.kind='direct'
            AND r.conversation_type='text' AND r.deleted_at IS NULL
          FOR NO KEY UPDATE OF r, c, member, person, recipient, ai"
    )
    .bind(human)
    .bind(room)
    .try_map(|row| Ok(Target {
        room: row.try_get("id")?,
        agent: row.try_get("agent_id")?,
        requester: human,
        room_topic: row.try_get("topic_id")?,
        connection: row.try_get("connection")?,
        service: row.try_get("service")?,
        room_locator: row.try_get("locator")?,
        human_id: row.try_get("human_id")?,
        human_external: row.try_get("human_external")?,
        human_name: row.try_get("human_name")?,
        recipient_id: row.try_get("recipient_id")?,
        recipient_external: row.try_get("recipient_external")?,
        recipient_name: row.try_get("recipient_name")?,
        active: false,
    }))
    .fetch_optional(&mut **db).await?;
    let Some(mut target) = target else { return Ok(None) };
    target.active = crate::standalone_room_read::native_owner(db, human, room)
        .await?.is_some_and(|owner| owner.available);
    Ok(Some(target))
}

pub async fn has_pending_interaction(db: &mut Tx<'_>, target: &Target) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_interactions
         WHERE connection_id=$1 AND service_id=$2 AND agent_id=$3 AND room_id IN ($4, $5)
           AND (user_id IS NULL OR user_id=$6) AND status='PENDING'
           AND (expires_at IS NULL OR expires_at>now()))",
    )
    .bind(target.connection).bind(target.service).bind(target.agent)
    .bind(&target.room).bind(&target.room_locator).bind(&target.human_external)
    .fetch_one(&mut **db).await
}

/// A pending Topic created by this exact input may coexist with that input's
/// reply. A new input still uses `has_pending_interaction` and must resolve it.
/// The returned choice needs a separate proof from the Dream receipt owner.
pub async fn sole_pending_topic_for_input(
    db: &mut Tx<'_>, target: &Target, input: &str,
) -> Result<Option<String>, Error> {
    let rows = query(
        "SELECT id::text, kind, metadata->>'subject_id' AS source
         FROM public.messenger_interactions
         WHERE connection_id=$1 AND service_id=$2 AND agent_id=$3 AND room_id IN ($4, $5)
           AND (user_id IS NULL OR user_id=$6) AND status='PENDING'
           AND (expires_at IS NULL OR expires_at>now())
         ORDER BY id LIMIT 2 FOR SHARE",
    ).bind(target.connection).bind(target.service).bind(target.agent)
        .bind(&target.room).bind(&target.room_locator).bind(&target.human_external)
        .fetch_all(&mut **db).await?;
    let [choice] = rows.as_slice() else { return Ok(None); };
    if choice.try_get::<&str, _>("kind")? == "topic_creation_approval"
        && choice.try_get::<Option<&str>, _>("source")? == Some(input)
    {
        return Ok(Some(choice.try_get("id")?));
    }
    Ok(None)
}

pub enum Existing {
    Missing,
    Receipt(String),
    Conflict,
}

/// Verify the scope of a reused native ID. A previously admitted immutable
/// submission is read back as-is and does not enqueue a second round.
pub async fn existing(
    db: &mut Tx<'_>, target: &Target, client: &str, text: &str,
    reply: Option<&str>, format: Option<&str>, expected_deep: Option<bool>, resource_uris: &[String],
) -> Result<Existing, Error> {
    let row = query(
        "SELECT m.id::text, m.messenger_room_id::text AS room, m.requester_user_id,
                m.sender_messenger_user_id::text AS sender, m.platform, m.service_id,
                m.text,m.reply_to,m.metadata,m.status,m.deleted_at IS NOT NULL AS retired
           FROM public.messenger_messages m
          WHERE m.connection_id=$1 AND m.remote_message_id=$2 AND m.direction='inbound'"
    ).bind(target.connection).bind(client).fetch_optional(&mut **db).await?;
    let Some(row) = row else { return Ok(Existing::Missing) };
    let metadata: Value = row.try_get("metadata")?;
    let same = !row.try_get::<bool, _>("retired")?
        && row.try_get::<Option<&str>, _>("room")? == Some(target.room.as_str())
        && row.try_get::<Option<i32>, _>("requester_user_id")? == Some(target.requester)
        && row.try_get::<Option<&str>, _>("sender")? == Some(target.human_id.as_str())
        && row.try_get::<&str, _>("platform")? == "internal"
        && row.try_get::<Option<i32>, _>("service_id")? == Some(target.service)
        && row.try_get::<&str, _>("text")? == text
        && row.try_get::<Option<&str>, _>("reply_to")? == reply
        && row.try_get::<&str, _>("status")? == "admitted"
        && metadata["chat_composer_text_format"].as_str() == format
        && metadata["chat_expected_deep"].as_bool() == expected_deep
        && metadata["task_requested"].is_null()
        && match metadata.get("resource_uris") {
            None => resource_uris.is_empty(),
            Some(saved) => *saved == json!(resource_uris),
        };
    Ok(if same { Existing::Receipt(row.try_get("id")?) } else { Existing::Conflict })
}

pub async fn resolve_reply(db: &mut Tx<'_>, target: &Target, message: &str) -> Result<Option<String>, Error> {
    query_scalar(
        "SELECT remote_message_id FROM public.messenger_messages
          WHERE id=$1::text::uuid AND messenger_room_id=$2::text::uuid
            AND deleted_at IS NULL AND metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb",
    ).bind(message).bind(&target.room).fetch_optional(&mut **db).await
}

pub struct InboundText<'a> {
    pub client: &'a str,
    pub text: &'a str,
    pub reply: Option<&'a str>,
    pub language: &'a str,
    pub format: Option<&'a str>,
    pub expected_deep: Option<bool>,
    pub resource_uris: &'a [String],
}

/// Linked Chat humans use the same private Contact owner as canonical ingest.
/// As in Messenger ingest, this enrichment may fail without losing the text.
pub async fn observe_contact(
    tx: &mut Tx<'_>, target: &Target, settings: &Settings,
) -> Result<Option<String>, Error> {
    let mut observation = tx.begin().await?;
    let outcome = messenger_contact_projection::observe(
        &mut observation,
        settings,
        Observation {
            owner_agent_id: target.agent,
            messaging_id: "internal",
            canonical_user_id: &target.human_external,
            display_name: &target.human_name,
            galaris_user_id: Some(target.requester),
        },
    ).await;
    match outcome {
        Ok(receipt) => {
            observation.commit().await?;
            Ok(Some(receipt.item_id))
        }
        Err(_) => {
            observation.rollback().await?;
            Ok(None)
        }
    }
}

pub async fn insert_text(
    db: &mut Tx<'_>, target: &Target, input: InboundText<'_>, contact: Option<&str>,
) -> Result<Option<String>, Error> {
    let mut metadata = json!({
        "sender_id": target.human_external,
        "sender_display_name": target.human_name,
        "sender_is_ai": false,
        "sender_agent_id": null,
        "sender_profile": {},
        "recipient_id": target.recipient_external,
        "recipient_display_name": target.recipient_name,
        "recipient_agent_id": target.agent,
        "recipient_is_ai": true,
        "language": input.language,
    });
    if let Some(format) = input.format {
        metadata["chat_composer_text_format"] = json!(format);
    }
    if let Some(expected) = input.expected_deep {
        metadata["chat_expected_deep"] = json!(expected);
    }
    if !input.resource_uris.is_empty() {
        metadata["resource_uris"] = json!(input.resource_uris);
    }
    query_scalar(
        "INSERT INTO public.messenger_messages
         (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
          messenger_user_id, sender_messenger_user_id, requester_user_id, room_id, user_id,
          text, reply_to, status, metadata, contact_memory_item_id, created_at, created_by)
         VALUES (gen_random_uuid(), $1, $2, 'internal', $3, 'inbound', $4::text::uuid,
                 $5::text::uuid, $5::text::uuid, $6, $7, $8, $9, $10, 'received', $11, $12::text::uuid,
                 clock_timestamp(), $6)
         ON CONFLICT (connection_id, remote_message_id, direction) DO NOTHING RETURNING id::text",
    )
    .bind(target.connection).bind(target.service).bind(input.client).bind(&target.room)
    .bind(&target.human_id).bind(target.requester).bind(&target.room_locator).bind(&target.human_external)
    .bind(input.text).bind(input.reply).bind(metadata).bind(contact)
    .fetch_optional(&mut **db).await
}

pub async fn mark_admitted(db: &mut Tx<'_>, target: &Target, id: &str) -> Result<(), Error> {
    let updated = query(
        "UPDATE public.messenger_messages SET status='admitted'
         WHERE id=$1::text::uuid AND messenger_room_id=$2::text::uuid
           AND platform='internal' AND direction='inbound' AND status='received'",
    ).bind(id).bind(&target.room).execute(&mut **db).await?.rows_affected();
    if updated != 1 {
        return Err(Error::Protocol("Canonical Chat message lost its admission identity".into()));
    }
    query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp(),updated_by=$2
           WHERE id=$1::text::uuid")
        .bind(&target.room).bind(target.requester).execute(&mut **db).await?;
    Ok(())
}

pub async fn receipt(db: &mut Tx<'_>, target: &Target, id: String) -> Result<Message, Error> {
    let viewer = Viewer::Human { id: target.requester, mail_edit: false, permission_decide: false };
    project_messages(db, &[id], Some(viewer)).await?.pop()
        .ok_or_else(|| Error::Protocol("Canonical Chat receipt was not found".into()))
}

/// Stage the local answer in the caller's Conversation completion transaction.
/// The caller must prove a durable provider result or an exact native action
/// settlement, then link and unhide the reply before committing.
pub async fn stage_round_reply(
    db: &mut Tx<'_>, target: &Target, round: &str, anchor: &str, text: &str,
) -> Result<(), Error> {
    let metadata = json!({
        "sender_id":target.recipient_external, "sender_display_name":target.recipient_name,
        "sender_agent_id":target.agent, "sender_is_ai":true, "sender_profile":{},
        "recipient_id":target.human_external, "recipient_display_name":target.human_name,
        "recipient_agent_id":null, "recipient_is_ai":false,
        "conversation_round_id":round, "conversation_output_pending":true,
    });
    query(
        "INSERT INTO public.messenger_messages
         (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
          messenger_user_id, sender_messenger_user_id, room_id, user_id, text, reply_to, status, metadata)
         VALUES (gen_random_uuid(), $1, $2, 'internal', $3, 'outbound', $4::text::uuid,
                 $5::text::uuid, $6::text::uuid, $7, $8, $9, $10, 'accepted', $11)",
    ).bind(target.connection).bind(target.service).bind(format!("standalone-round:{round}"))
        .bind(&target.room).bind(&target.human_id).bind(&target.recipient_id)
        .bind(&target.room_locator).bind(&target.human_external).bind(text).bind(anchor).bind(metadata)
        .execute(&mut **db).await?;
    query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1::text::uuid")
        .bind(&target.room).execute(&mut **db).await?;
    Ok(())
}

/// Publish only through the Deep owner's locked terminal transaction.
/// The real input, native identities and reply link remain Messenger facts.
pub async fn publish_deep_reply(
    db: &mut Tx<'_>,
    target: &Target,
    session: &str,
    submission: &str,
    input: &str,
    text: &str,
) -> Result<String, Error> {
    let metadata = json!({
        "sender_id":target.recipient_external,"sender_display_name":target.recipient_name,
        "sender_agent_id":target.agent,"sender_is_ai":true,"sender_profile":{},
        "recipient_id":target.human_external,"recipient_display_name":target.human_name,
        "recipient_agent_id":null,"recipient_is_ai":false,
        "deep_session":session,"deep_submission":submission,
    });
    let message = query_scalar(
        "INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
           messenger_user_id,sender_messenger_user_id,room_id,user_id,text,reply_to,status,metadata)
         SELECT gen_random_uuid(), m.connection_id,m.service_id,'internal',$1,'outbound',m.messenger_room_id,
                $2::text::uuid,$3::text::uuid,$4,$5,$6,m.remote_message_id,'accepted',$7
           FROM public.messenger_messages m WHERE m.id=$8::text::uuid AND m.messenger_room_id=$9::text::uuid
             AND m.connection_id=$10 AND m.service_id=$11 AND m.requester_user_id=$12
             AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
             AND m.sender_messenger_user_id=$2::text::uuid AND m.deleted_at IS NULL
         RETURNING id::text",
    )
    .bind(format!("standalone-deep:{submission}"))
    .bind(&target.human_id).bind(&target.recipient_id).bind(&target.room_locator)
    .bind(&target.human_external).bind(text).bind(metadata).bind(input).bind(&target.room)
    .bind(target.connection).bind(target.service).bind(target.requester)
    .fetch_one(&mut **db).await?;
    query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1::text::uuid")
        .bind(&target.room).execute(&mut **db).await?;
    Ok(message)
}
