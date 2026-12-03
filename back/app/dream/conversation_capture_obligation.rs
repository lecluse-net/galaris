//! Preflight for the historical Conversation Memory scanner, not a claim.
//! An unclassified round can become eligible after a Topic is approved.
//! Never persist a no-op receipt for today's absence of a Topic.

use galaris_database::{Error, Postgres, Row, Transaction, query};

#[derive(Clone, Copy)]
pub enum Phase {
    BeforeDelivery,
    Published,
}

/// Comes from a canonical and already authorized direct Chat target. The
/// caller holds Room and current Dialogue authority in this transaction.
pub struct LiveText<'a> {
    pub round: &'a str,
    pub room: &'a str,
    pub anchor: &'a str,
    pub agent: i32,
    pub requester: i32,
    pub phase: Phase,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Obligation {
    /// Currently outside the source predicate. There is still no receipt.
    Ineligible,
    /// The classified source requires the actual Dream capture consumer.
    Required,
    /// The caller cannot prove where this source belongs. Fail closed.
    Unproven,
}

pub async fn live_text(
    tx: &mut Transaction<'_, Postgres>,
    source: LiveText<'_>,
) -> Result<Obligation, Error> {
    let rows = query(
        "SELECT name,lower(btrim(value)) AS value FROM public.params
          WHERE name IN ('DREAM_ENABLED','MEMORY_CAPTURE_ENABLED') ORDER BY name FOR SHARE",
    )
    .fetch_all(&mut **tx)
    .await?;
    let [dream, memory] = rows.as_slice() else {
        return Ok(Obligation::Unproven);
    };
    let (Some(dream), Some(memory)) = (
        flag(dream.try_get("value")?),
        flag(memory.try_get("value")?),
    ) else {
        return Ok(Obligation::Unproven);
    };
    let row = query(SOURCE)
        .bind(source.round)
        .bind(source.room)
        .bind(source.anchor)
        .bind(source.agent)
        .bind(source.requester)
        .bind(matches!(source.phase, Phase::Published))
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(Obligation::Unproven);
    };
    if !dream || !memory {
        return Ok(Obligation::Ineligible);
    }
    // The historical scanner requires a classified Round. Neither a room
    // with an unapplied pin nor an already classified anchor proves absence.
    let round: Option<&str> = row.try_get("round_topic")?;
    let room: Option<&str> = row.try_get("room_topic")?;
    let input: Option<&str> = row.try_get("anchor_topic")?;
    let overridden: bool = row.try_get("topic_overridden")?;
    Ok(match (round, room, input, overridden) {
        (Some(_), _, _, _) => Obligation::Required,
        (None, None, None, false) => Obligation::Ineligible,
        _ => Obligation::Unproven,
    })
}

fn flag(value: Option<&str>) -> Option<bool> {
    match value? {
        "1" | "true" | "t" | "y" | "yes" | "on" => Some(true),
        "0" | "false" | "f" | "n" | "no" | "off" => Some(false),
        _ => None,
    }
}

const SOURCE: &str = "
SELECT r.topic_id::text AS round_topic, room.topic_id::text AS room_topic,
       input.topic_id::text AS anchor_topic, input.topic_overridden
  FROM public.conversation_rounds r
  JOIN public.messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
       AND room.kind='direct' AND room.conversation_type='text'
  JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=$4
  JOIN public.services service ON service.id=c.service_id AND service.code='chat'
  JOIN public.users account ON account.id=r.requester_user_id AND account.is_active
  JOIN public.agents agent ON agent.id=c.agent_id AND agent.deleted_at IS NULL
  JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input' AND l.sequence=1
  JOIN public.messenger_messages input ON input.id=l.message_id AND input.id=$3::text::uuid
       AND input.messenger_room_id=room.id AND input.connection_id=c.id AND input.service_id=service.id
       AND input.platform='internal' AND input.direction='inbound' AND input.status='admitted'
       AND input.deleted_at IS NULL AND input.requester_user_id=account.id AND btrim(input.text)<>''
  JOIN public.messenger_users person ON person.id=input.sender_messenger_user_id
       AND person.id=input.messenger_user_id AND person.service_id=service.id AND person.galaris_user_id=account.id
       AND person.external_id='user:'||account.id::text AND NOT person.is_ai AND person.deleted_at IS NULL
  JOIN public.messenger_room_users membership ON membership.room_id=room.id AND membership.user_id=person.id
       AND membership.role='owner'
 WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND account.id=$5
   AND r.driver_code='internal' AND NOT r.response_only AND r.voice_session_id IS NULL
   AND NOT r.contact_authorization_pending
   AND NOT EXISTS (SELECT FROM public.conversation_round_messages other
                    WHERE other.round_id=r.id AND other.role='input' AND other.message_id<>input.id)
   AND (($6 AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
          AND r.finished_at IS NOT NULL AND l.consumed_at=r.finished_at)
        OR (NOT $6 AND r.status IN ('FROZEN','CLAIMED','RUNNING') AND r.delivery_state='PENDING'
          AND r.finished_at IS NULL AND l.consumed_at IS NULL))
 FOR SHARE OF r,room,c,service,account,agent,l,input,person,membership";
