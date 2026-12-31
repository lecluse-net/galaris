//! Journal one externally visible reply per durable caller operation.
//!
//! This is not a permission grant or a dispatch scheduler. The caller must
//! own the effect, revalidate its rights and the transport policy, commit the
//! claim before network I/O, and use only a newly returned Attempt to send.

use std::{error::Error, fmt};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::external_ingress::{
    IngressError, RoomKind, Scope,
    input::{ContactAuthority, ExternalInput, InputStatus, live_contact_authority, lock_input},
};

type Tx<'a> = Transaction<'a, Postgres>;
const EVIDENCE: &str = "rust_external_delivery/v1";
const LOCAL_REMOTE_PREFIX: &str = "galaris:delivery:";

/// One prevalidated provider text split. A caller cannot append a different
/// tail, or replay only a prefix, after the first part's claim is durable.
pub(crate) struct DeliveryBatch<'a> {
    id: Uuid,
    parts: &'a [&'a str],
    digest: String,
}

impl<'a> DeliveryBatch<'a> {
    pub(crate) fn new(id: Uuid, parts: &'a [&'a str]) -> Result<Self, DeliveryError> {
        if id.is_nil() || parts.is_empty() {
            return Err(DeliveryError::Invalid);
        }
        let mut digest = Sha256::new();
        digest.update(b"galaris:external-delivery-batch/v1");
        // The immutable v1 delivery digest encodes counts and byte lengths
        // as u32. All parts must be journalled in the supplied order.
        digest.update(
            u32::try_from(parts.len())
                .map_err(|_| DeliveryError::Invalid)?
                .to_be_bytes(),
        );
        for part in parts {
            if part.trim().is_empty() || part.contains('\0') {
                return Err(DeliveryError::Invalid);
            }
            digest.update(
                u32::try_from(part.len())
                    .map_err(|_| DeliveryError::Invalid)?
                    .to_be_bytes(),
            );
            digest.update(part.as_bytes());
        }
        Ok(Self {
            id,
            parts,
            digest: hex::encode(digest.finalize()),
        })
    }

    pub(crate) fn part_count(&self) -> u32 {
        self.parts.len() as u32
    }
}

pub(crate) struct Anchor {
    referrer: bool,
    room_kind: RoomKind,
    row: ExternalInput,
}

impl Anchor {
    pub(crate) fn room_id(&self) -> &str {
        &self.row.room_locator
    }

    pub(crate) fn remote_id(&self) -> &str {
        &self.row.remote
    }

    pub(crate) fn bot_id(&self) -> &str {
        &self.row.bot_external
    }

    pub(crate) fn sender_id(&self) -> &str {
        &self.row.sender_external
    }

    pub(crate) fn room_kind(&self) -> RoomKind {
        self.room_kind
    }
}

pub(crate) struct Attempt {
    row: Uuid,
    scope: Scope,
    anchor: Anchor,
    evidence: Value,
    replies: bool,
}

pub(crate) enum Claim {
    Attempt(Attempt),
    Sent(Uuid),
    NotSafeToRetry,
}

pub(crate) struct Sent<'a> {
    pub remote_id: &'a str,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug)]
pub(crate) enum DeliveryError {
    Revoked,
    Invalid,
    Conflict,
    Storage(sqlx::Error),
}

impl fmt::Display for DeliveryError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Revoked => "The Messenger reply scope is no longer authorized.",
            Self::Invalid => "The Messenger delivery observation is invalid.",
            Self::Conflict => "The Messenger delivery identity conflicts with an existing receipt.",
            Self::Storage(_) => "The Messenger delivery could not be journaled.",
        })
    }
}

impl Error for DeliveryError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for DeliveryError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<IngressError> for DeliveryError {
    fn from(error: IngressError) -> Self {
        match error {
            IngressError::Revoked => Self::Revoked,
            IngressError::Invalid | IngressError::CursorMoved(_) => Self::Invalid,
            IngressError::Storage(error) => Self::Storage(error),
        }
    }
}

/// Resolve the reply from the exact admitted input, not a model-supplied chat
/// identifier. Both provider identities must still be members of this room.
pub(crate) async fn resolve_anchor(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
) -> Result<Anchor, DeliveryError> {
    resolve(db, scope, source, false).await
}

/// A Goal may contact an already linked human in an imported direct room.
/// This does not admit the historical message to the conversation worker.
pub(crate) async fn resolve_referrer(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
) -> Result<Anchor, DeliveryError> {
    resolve(db, scope, source, true).await
}

async fn resolve(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
    referrer: bool,
) -> Result<Anchor, DeliveryError> {
    let row = lock_input(db, scope, source).await?;
    let historical = referrer && (scope.protocol == "one_bot" || Some(scope.protocol) == crate::modules::ROOM_PROTOCOL) && row.is_direct()
        && row.status() == InputStatus::Received && row.requester_user_id().is_some();
    if (!historical && row.status() != InputStatus::Admitted)
        || !matches!(live_contact_authority(db, scope, &row).await?, ContactAuthority::Allowed)
    {
        return Err(DeliveryError::Revoked);
    }
    Ok(Anchor { referrer, room_kind: row.room_kind(), row })
}

fn evidence(batch: &DeliveryBatch<'_>, part: u32, anchor: &ExternalInput, scope: Scope) -> Value {
    json!({
        "delivery_id":batch.id, "part":part, "part_count":batch.part_count(), "digest":batch.digest,
        "anchor":anchor.id, "room":anchor.room,
        "room_locator":anchor.room_locator, "remote_anchor":anchor.remote,
        "human":anchor.sender, "bot":anchor.bot, "kind":anchor.kind,
        "agent":scope.agent_id,
    })
}

fn part_id(delivery: Uuid, part: u32) -> Uuid {
    let mut name = b"galaris:external-delivery/v1:".to_vec();
    name.extend_from_slice(&part.to_be_bytes());
    Uuid::new_v5(&delivery, &name)
}

#[derive(sqlx::FromRow)]
struct Stored {
    connection_id: i32,
    service_id: Option<i32>,
    platform: String,
    direction: String,
    text: String,
    status: String,
    evidence: Option<Value>,
    live: bool,
    message_room: Option<Uuid>,
    locator: Option<String>,
    remote_message_id: String,
}

async fn load(db: &mut Tx<'_>, id: Uuid) -> Result<Option<Stored>, sqlx::Error> {
    sqlx::query_as(
        "SELECT connection_id,service_id,platform,direction,text,status,metadata->$2::text AS evidence,
                deleted_at IS NULL AS live,messenger_room_id AS message_room,room_id AS locator,
                remote_message_id
         FROM public.messenger_messages WHERE id=$1 FOR SHARE",
    )
    .bind(id)
    .bind(EVIDENCE)
    .fetch_optional(&mut **db)
    .await
}

impl Stored {
    fn matches(&self, scope: Scope, evidence: &Value) -> bool {
        self.connection_id == scope.connection_id
            && self.service_id == Some(scope.service_id)
            && self.platform == scope.protocol
            && self.direction == "outbound"
            && self.evidence.as_ref() == Some(evidence)
    }

    fn sent_in(&self, room: &ExternalInput) -> bool {
        self.live
            && matches!(self.status.as_str(), "sent" | "delivered" | "read")
            && self.message_room == Some(room.room)
            && self.locator.as_deref() == Some(room.room_locator.as_str())
    }
}

/// Claim one text part before transport. The reservation does not belong to
/// any visible room history until the provider confirms it with a real ID.
/// A lost claim, rejection or ambiguous response is never automatically sent
/// again. Subsequent parts require the preceding part's exact sent receipt.
pub(crate) async fn claim(
    db: &mut Tx<'_>,
    scope: Scope,
    anchor: &Anchor,
    batch: &DeliveryBatch<'_>,
    part: u32,
) -> Result<Claim, DeliveryError> {
    let text = batch.parts.get(part as usize).copied().ok_or(DeliveryError::Invalid)?;
    let live = resolve(db, scope, anchor.row.id, anchor.referrer).await?;
    if !anchor.row.same_destination(&live.row) {
        return Err(DeliveryError::Revoked);
    }
    let id = part_id(batch.id, part);
    let binding = evidence(batch, part, &live.row, scope);
    if let Some(previous_part) = part.checked_sub(1) {
        let expected = evidence(batch, previous_part, &live.row, scope);
        let Some(previous) = load(db, part_id(batch.id, previous_part)).await? else {
            return Ok(Claim::NotSafeToRetry);
        };
        if !previous.matches(scope, &expected) {
            return Err(DeliveryError::Conflict);
        }
        if !previous.sent_in(&live.row) {
            return Ok(Claim::NotSafeToRetry);
        }
    }
    let metadata = json!({
        (EVIDENCE):binding,
        "conversation_output_pending":true,
        "sender_id":live.row.bot_external, "sender_display_name":live.row.bot_label,
        "sender_agent_id":scope.agent_id, "sender_is_ai":true,
        "recipient_id":live.row.sender_external, "recipient_display_name":live.row.sender_label,
        "recipient_is_ai":false,
    });
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO public.messenger_messages (id,connection_id,service_id,platform,remote_message_id,
             direction,sender_messenger_user_id,messenger_user_id,user_id,text,status,metadata,counts_as_unread)
         VALUES($1,$2,$3,$4,$5,'outbound',$6,$7,$8,$9,'sending',$10,false)
         ON CONFLICT(id) DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(scope.protocol)
    .bind(format!("{LOCAL_REMOTE_PREFIX}{id}"))
    .bind(live.row.bot)
    .bind(live.row.sender)
    .bind(&live.row.sender_external)
    .bind(text)
    .bind(metadata)
    .fetch_optional(&mut **db)
    .await?;
    if inserted.is_some() {
        return Ok(Claim::Attempt(Attempt {
            row: id,
            scope,
            anchor: live,
            evidence: binding,
            replies: part == 0,
        }));
    }
    let existing = load(db, id).await?.ok_or(DeliveryError::Conflict)?;
    if !existing.matches(scope, &binding) || existing.text != text {
        return Err(DeliveryError::Conflict);
    }
    if existing.sent_in(&live.row) {
        Ok(Claim::Sent(id))
    } else {
        Ok(Claim::NotSafeToRetry)
    }
}

fn same_scope(left: Scope, right: Scope) -> bool {
    left.connection_id == right.connection_id
        && left.service_id == right.service_id
        && left.protocol == right.protocol
        && left.agent_id == right.agent_id
}

/// Publish the provider's actual ID only with the live account and exact
/// reservation. If the receipt can't be confirmed, the caller must leave the
/// sending record in place or mark it unknown, never call the provider again.
pub(crate) async fn finish(
    db: &mut Tx<'_>,
    scope: Scope,
    attempt: &Attempt,
    sent: Sent<'_>,
) -> Result<Uuid, DeliveryError> {
    if !same_scope(scope, attempt.scope)
        || sent.remote_id.trim().is_empty()
        || sent.remote_id.starts_with(LOCAL_REMOTE_PREFIX)
        || sent.remote_id.contains('\0')
        || sent.remote_id.chars().count() > 512
    {
        return Err(DeliveryError::Invalid);
    }
    let anchor = resolve(db, scope, attempt.anchor.row.id, attempt.anchor.referrer).await?;
    if !attempt.anchor.row.same_destination(&anchor.row) {
        return Err(DeliveryError::Revoked);
    }
    let room = anchor.row.room;
    let updated = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.messenger_messages
         SET remote_message_id=$6,status='sent',messenger_room_id=$7,room_id=$8,reply_to=$9,
             topic_id=$10,topic_overridden=$11,created_at=$12,updated_at=clock_timestamp(),
             metadata=metadata-'conversation_output_pending'
         WHERE id=$1 AND connection_id=$2 AND service_id=$3 AND platform=$4 AND direction='outbound'
           AND metadata->'rust_external_delivery/v1'=$5 AND status='sending' AND deleted_at IS NULL
         RETURNING id",
    )
    .bind(attempt.row)
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(scope.protocol)
    .bind(&attempt.evidence)
    .bind(sent.remote_id)
    .bind(room)
    .bind(&anchor.row.room_locator)
    .bind(attempt.replies.then_some(anchor.row.remote.as_str()))
    .bind(attempt.anchor.row.topic)
    .bind(attempt.anchor.row.topic_overridden)
    .bind(sent.observed_at)
    .fetch_optional(&mut **db)
    .await?;
    let Some(updated) = updated else {
        let existing = load(db, attempt.row).await?.ok_or(DeliveryError::Conflict)?;
        return if existing.matches(scope, &attempt.evidence)
            && existing.sent_in(&anchor.row)
            && existing.remote_message_id == sent.remote_id
        {
            Ok(attempt.row)
        } else {
            Err(DeliveryError::Conflict)
        };
    };
    sqlx::query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(room)
        .execute(&mut **db)
        .await?;
    Ok(updated)
}

pub(crate) async fn reject(
    db: &mut Tx<'_>,
    scope: Scope,
    attempt: &Attempt,
) -> Result<(), DeliveryError> {
    close_attempt(db, scope, attempt, "failed").await
}

pub(crate) async fn mark_unknown(
    db: &mut Tx<'_>,
    scope: Scope,
    attempt: &Attempt,
) -> Result<(), DeliveryError> {
    close_attempt(db, scope, attempt, "unknown").await
}

// Closing an existing opaque attempt records no new effect. It still works if
// the connection was revoked while the request was in flight.
async fn close_attempt(
    db: &mut Tx<'_>,
    scope: Scope,
    attempt: &Attempt,
    status: &str,
) -> Result<(), DeliveryError> {
    if !same_scope(scope, attempt.scope) {
        return Err(DeliveryError::Revoked);
    }
    let changed = sqlx::query(
        "UPDATE public.messenger_messages SET status=$6,updated_at=clock_timestamp()
         WHERE id=$1 AND connection_id=$2 AND service_id=$3 AND platform=$4 AND direction='outbound'
           AND metadata->'rust_external_delivery/v1'=$5 AND status='sending' AND deleted_at IS NULL",
    )
    .bind(attempt.row)
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(scope.protocol)
    .bind(&attempt.evidence)
    .bind(status)
    .execute(&mut **db)
    .await?;
    if changed.rows_affected() == 1 {
        return Ok(());
    }
    let existing = load(db, attempt.row).await?.ok_or(DeliveryError::Conflict)?;
    if existing.live && existing.matches(scope, &attempt.evidence) && existing.status == status {
        Ok(())
    } else {
        Err(DeliveryError::Conflict)
    }
}

#[cfg(test)]
#[path = "tests/external_delivery/mod.rs"]
mod tests;
