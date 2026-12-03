//! Initial live Topic classification receipt for canonical internal Chat.
//!
//! No Conversation round or Topic is needed to create this reservation.
//! The caller owns Chat delivery authority and Dream Decision/companion
//! admission. An existing receipt never starts another live classification.
//! Expired native leases may be rotated only to reconcile a prior provider
//! attempt, not to infer again from an ambiguous delivery.

use galaris_database::{
    Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar,
};
use serde_json::Value;

type Tx<'a> = Transaction<'a, Postgres>;

pub const MECHANISM: &str = "topic.classify_message";
const NATIVE_OWNER: &str = "galaris-standalone-topic/v1:";

pub struct Scope {
    pub source: String,
    pub room: String,
    pub requester: i32,
    pub agent: i32,
}

pub struct LeasePolicy<'a> {
    pub worker: &'a str,
    pub seconds: i32,
}

pub struct Claim {
    pub receipt: String,
    pub lease: String,
    pub source: String,
    pub room: String,
    pub requester: i32,
    pub agent: i32,
}

impl Claim {
    pub fn correlation_ref(&self) -> String {
        format!("dream-receipt:{}", self.receipt)
    }
}

pub struct Current {
    pub prepared_payload: Option<Value>,
    pub lease_remaining_ms: i64,
}

pub enum Failure {
    Confirmed,
    Ambiguous,
}

/// Read the canonical identities needed to acquire the Messenger owner's lock.
/// A successful read alone authorizes neither reservation nor inference.
pub async fn inspect_scope(db: &mut PgConnection, source: &str) -> Result<Option<Scope>, Error> {
    query(INSPECT)
        .bind(source)
        .try_map(|row| {
            Ok(Scope {
                source: row.try_get("source")?,
                room: row.try_get("room")?,
                requester: row.try_get("requester")?,
                agent: row.try_get("agent")?,
            })
        })
        .fetch_optional(db)
        .await
}

/// Call after acquiring Messenger delivery authority for the exact scope.
/// Keep locks ordered Room, Message, DreamReceipt and commit before inference.
pub async fn claim_initial(
    db: &mut Tx<'_>,
    scope: &Scope,
    policy: LeasePolicy<'_>,
) -> Result<Option<Claim>, Error> {
    let owner = native_owner(&policy)?;
    if !lock_room(db, &scope.room, true).await? {
        return Ok(None);
    }

    query(INITIAL)
        .bind(&scope.source)
        .bind(&scope.room)
        .bind(scope.requester)
        .bind(scope.agent)
        .bind(MECHANISM)
        .bind(owner)
        .bind(policy.seconds)
        .try_map(|row| decode_claim(row, &scope.room, scope.requester, scope.agent))
        .fetch_optional(&mut **db)
        .await
}

/// Inspect the old ownership identity for a known source. The only permitted
/// follow-up is reconciliation of this existing native receipt, not a new
/// submit. Nothing is locked or changed by this read.
pub async fn inspect_expired(db: &mut PgConnection, scope: &Scope) -> Result<Option<Claim>, Error> {
    query(INSPECT_EXPIRED)
        .bind(&scope.source)
        .bind(&scope.room)
        .bind(scope.requester)
        .bind(scope.agent)
        .bind(MECHANISM)
        .bind(NATIVE_OWNER)
        .try_map(|row| decode_claim(row, &scope.room, scope.requester, scope.agent))
        .fetch_optional(db)
        .await
}

/// Rotate only the exact expired native lease for reconciliation. The worker
/// must use the existing physical receipt or close its ambiguous/failure
/// state, never infer from the absence of an acknowledgement. Taking ownership
/// again doesn't change the attempts, payload, cost, or provider identity.
pub async fn reclaim_expired(
    db: &mut Tx<'_>,
    previous: &Claim,
    policy: LeasePolicy<'_>,
) -> Result<Option<Claim>, Error> {
    let owner = native_owner(&policy)?;
    if !lock_room(db, &previous.room, false).await? {
        return Ok(None);
    }
    let source = query_scalar::<_, bool>(LOCK_RECLAIM_SOURCE)
        .bind(&previous.source)
        .bind(&previous.room)
        .bind(previous.requester)
        .bind(previous.agent)
        .bind(MECHANISM)
        .fetch_optional(&mut **db)
        .await?;
    if source.is_none() {
        return Ok(None);
    }

    query(RECLAIM)
        .bind(&previous.receipt)
        .bind(&previous.lease)
        .bind(&previous.source)
        .bind(MECHANISM)
        .bind(NATIVE_OWNER)
        .bind(owner)
        .bind(policy.seconds)
        .try_map(|row| decode_claim(row, &previous.room, previous.requester, previous.agent))
        .fetch_optional(&mut **db)
        .await
}

fn native_owner(policy: &LeasePolicy<'_>) -> Result<String, Error> {
    if policy.worker.trim().is_empty()
        || policy.worker.chars().count() > 200 - NATIVE_OWNER.len()
        || !(60..=7200).contains(&policy.seconds)
    {
        return Err(Error::Protocol("invalid Dream Topic lease policy".into()));
    }
    Ok(format!("{NATIVE_OWNER}{}", policy.worker))
}

fn decode_claim(row: PgRow, room: &str, requester: i32, agent: i32) -> Result<Claim, Error> {
    Ok(Claim {
        receipt: row.try_get("receipt")?,
        lease: row.try_get("lease")?,
        source: row.try_get("source")?,
        room: room.to_owned(),
        requester,
        agent,
    })
}

async fn lock_room(db: &mut Tx<'_>, room: &str, unclassified: bool) -> Result<bool, Error> {
    Ok(query_scalar::<_, bool>(
        "SELECT true FROM public.messenger_rooms
         WHERE id=$1::text::uuid AND deleted_at IS NULL AND (NOT $2 OR topic_id IS NULL)
         FOR UPDATE SKIP LOCKED",
    )
    .bind(room)
    .bind(unclassified)
    .fetch_optional(&mut **db)
    .await?
    .is_some())
}

/// Check the exact running lease after the caller has locked Room and Message.
/// The application must still check its Topic-specific preconditions.
pub async fn lock_current(db: &mut Tx<'_>, claim: &Claim) -> Result<Option<Current>, Error> {
    query(LOCK_CURRENT)
        .bind(&claim.source)
        .bind(&claim.room)
        .bind(claim.requester)
        .bind(claim.agent)
        .bind(&claim.receipt)
        .bind(&claim.lease)
        .bind(MECHANISM)
        .bind(NATIVE_OWNER)
        .try_map(|row| {
            Ok(Current {
                prepared_payload: row.try_get("prepared_payload")?,
                lease_remaining_ms: row.try_get("lease_remaining_ms")?,
            })
        })
        .fetch_optional(&mut **db)
        .await
}

/// Stage the validated decision and cost for this lease. An exact repeated
/// checkpoint is accepted, but an independent decision cannot replace it.
/// Call after Room and Message locks. Any external effect must wait for a
/// committed checkpoint. A database-only effect can share the caller's
/// transaction when the verified provider result is already durable.
pub async fn store_prepared(
    db: &mut Tx<'_>,
    claim: &Claim,
    payload: &Value,
    cost: f64,
) -> Result<bool, Error> {
    if !payload.is_object() || !cost.is_finite() || cost < 0.0 {
        return Err(Error::Protocol("invalid Dream Topic checkpoint".into()));
    }
    if lock_current(db, claim).await?.is_none() {
        return Ok(false);
    }
    let result = query(STORE_PREPARED)
        .bind(&claim.receipt)
        .bind(&claim.lease)
        .bind(&claim.source)
        .bind(MECHANISM)
        .bind(payload)
        .bind(cost)
        .execute(&mut **db)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Finish the exact leased receipt in the same transaction as the qualified
/// Topic/Choice effect. Never mark an unprepared receipt as successful.
pub async fn settle(db: &mut Tx<'_>, claim: &Claim, result_count: i32) -> Result<bool, Error> {
    if !(0..=1).contains(&result_count) {
        return Err(Error::Protocol("invalid Dream Topic result count".into()));
    }
    if lock_current(db, claim).await?.is_none() {
        return Ok(false);
    }
    let result = query(SETTLE)
        .bind(&claim.receipt)
        .bind(&claim.lease)
        .bind(&claim.source)
        .bind(MECHANISM)
        .bind(result_count)
        .execute(&mut **db)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Close the exact native lease after provider failure or uncertainty without
/// fabricating a checkpoint, Topic, or success. Admission refusal *before*
/// submitting a request is not a provider failure and must not use this API.
pub async fn fail_current(db: &mut Tx<'_>, claim: &Claim, failure: Failure) -> Result<bool, Error> {
    if lock_current(db, claim).await?.is_none() {
        return Ok(false);
    }
    let reason = match failure {
        Failure::Confirmed => "Topic classification provider result could not be used.",
        Failure::Ambiguous => {
            "Topic classification provider receipt is uncertain and was not replayed."
        }
    };
    let result = query(FAIL_CURRENT)
        .bind(&claim.receipt)
        .bind(&claim.lease)
        .bind(&claim.source)
        .bind(MECHANISM)
        .bind(reason)
        .execute(&mut **db)
        .await?;
    Ok(result.rows_affected() == 1)
}

// Scope is derived from the Message itself. Neither a detached external user
// identifier nor a later Conversation round supplies authority for it.
macro_rules! canonical_source {
    () => {
        "
        FROM public.messenger_messages m
        JOIN public.messenger_rooms room ON room.id=m.messenger_room_id
             AND room.connection_id=m.connection_id AND room.deleted_at IS NULL
             AND room.kind='direct' AND room.conversation_type='text'
        JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.service_id=m.service_id
        JOIN public.services service ON service.id=c.service_id AND service.code='chat'
        JOIN public.agents agent ON agent.id=c.agent_id AND agent.deleted_at IS NULL
        JOIN public.users account ON account.id=m.requester_user_id AND account.is_active
        JOIN public.messenger_users human ON human.id=m.sender_messenger_user_id
             AND human.id=m.messenger_user_id AND human.service_id=service.id
             AND human.galaris_user_id=account.id AND human.external_id='user:' || account.id::text
             AND m.user_id=human.external_id AND NOT human.is_ai AND human.deleted_at IS NULL
        "
    };
}

macro_rules! source_message {
    () => {
        "
        m.id=$1::text::uuid AND m.direction='inbound' AND m.platform='internal'
          AND m.status='admitted' AND m.deleted_at IS NULL
        "
    };
}

macro_rules! active_room_receipt {
    () => {
        "
        AND NOT EXISTS (
            SELECT FROM public.dream_receipts active
            JOIN public.messenger_messages ongoing ON ongoing.id::text=active.subject_id
            WHERE active.mechanism_key=$5 AND active.subject_kind='message' AND active.status='running'
              AND active.lease_expires_at > statement_timestamp()
              AND ongoing.messenger_room_id=room.id)
        "
    };
}

const INSPECT: &str = concat!(
    "SELECT m.id::text AS source, room.id::text AS room, account.id AS requester, c.agent_id AS agent",
    canonical_source!(),
    "WHERE ",
    source_message!(),
);

const INSPECT_EXPIRED: &str = concat!(
    "SELECT receipt.id::text AS receipt, receipt.lease_token::text AS lease, m.id::text AS source",
    canonical_source!(),
    "
    JOIN public.dream_receipts receipt ON receipt.mechanism_key=$5
        AND receipt.subject_kind='message' AND receipt.subject_id=m.id::text
        AND receipt.status='running' AND receipt.lease_token IS NOT NULL
        AND receipt.lease_expires_at <= clock_timestamp()
        AND starts_with(receipt.lease_owner,$6)
    WHERE ",
    source_message!(),
    " AND room.id=$2::text::uuid AND account.id=$3 AND c.agent_id=$4 ",
);

// Live admission does not take over an expired, failed, or successful receipt.
// Idle retry/replay chooses that work separately. An unresolved approval or a
// currently leased sibling also blocks only its own room.
const INITIAL: &str = concat!(
    "WITH input AS MATERIALIZED (SELECT m.id ",
    canonical_source!(),
    "WHERE ",
    source_message!(),
    "
        AND room.id=$2::text::uuid AND account.id=$3 AND c.agent_id=$4
        AND room.topic_id IS NULL AND m.topic_id IS NULL AND NOT m.topic_overridden
        AND length(trim(m.text)) > 0
        AND NOT EXISTS (
            SELECT FROM public.messenger_interactions approval
            WHERE approval.kind='topic_creation_approval'
              AND approval.connection_id=c.id AND approval.room_id=room.id::text
              AND (approval.status='PROCESSING'
                OR (approval.status='PENDING' AND approval.expires_at > statement_timestamp())))
        AND NOT EXISTS (
            SELECT FROM public.dream_receipts existing
            WHERE existing.mechanism_key=$5 AND existing.subject_kind='message'
              AND existing.subject_id=m.id::text)
    ",
    active_room_receipt!(),
    "
        FOR UPDATE OF m SKIP LOCKED
    )
    INSERT INTO public.dream_receipts
        (id, mechanism_key, subject_kind, subject_id, status, attempts, available_at,
         lease_token, lease_owner, lease_expires_at)
    SELECT gen_random_uuid(), $5, 'message', input.id::text, 'running', 1,
           statement_timestamp(), gen_random_uuid(), $6,
           statement_timestamp() + $7::integer * interval '1 second'
    FROM input
    ON CONFLICT ON CONSTRAINT uq_dream_receipt_subject DO NOTHING
    RETURNING id::text AS receipt, lease_token::text AS lease, subject_id AS source"
);

const LOCK_RECLAIM_SOURCE: &str = concat!(
    "SELECT true ",
    canonical_source!(),
    "WHERE ",
    source_message!(),
    " AND room.id=$2::text::uuid AND account.id=$3 AND c.agent_id=$4 ",
    active_room_receipt!(),
    " FOR UPDATE OF m SKIP LOCKED ",
);

const RECLAIM: &str = "
    WITH expired AS MATERIALIZED (
        SELECT id FROM public.dream_receipts
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND subject_id=$3
          AND mechanism_key=$4 AND subject_kind='message' AND status='running'
          AND lease_expires_at <= clock_timestamp() AND starts_with(lease_owner,$5)
        FOR NO KEY UPDATE SKIP LOCKED
    )
    UPDATE public.dream_receipts receipt SET lease_token=gen_random_uuid(), lease_owner=$6,
        lease_expires_at=statement_timestamp() + $7::integer * interval '1 second',updated_at=clock_timestamp()
    FROM expired WHERE expired.id=receipt.id
    RETURNING receipt.id::text AS receipt, receipt.lease_token::text AS lease, receipt.subject_id AS source
";

const LOCK_CURRENT: &str = concat!(
    "SELECT receipt.prepared_payload, GREATEST(0, FLOOR(
        EXTRACT(EPOCH FROM (receipt.lease_expires_at-clock_timestamp())) * 1000
     ))::bigint AS lease_remaining_ms",
    canonical_source!(),
    "
    JOIN public.dream_receipts receipt ON receipt.id=$5::text::uuid
        AND receipt.mechanism_key=$7 AND receipt.subject_kind='message'
        AND receipt.subject_id=m.id::text AND receipt.status='running'
        AND receipt.lease_token=$6::text::uuid AND receipt.lease_expires_at > clock_timestamp()
        AND starts_with(receipt.lease_owner,$8)
    WHERE ",
    source_message!(),
    "
      AND room.id=$2::text::uuid AND account.id=$3 AND c.agent_id=$4
    FOR NO KEY UPDATE OF receipt SKIP LOCKED"
);

const STORE_PREPARED: &str = "
    UPDATE public.dream_receipts SET prepared_payload=$5, cost=$6, updated_at=clock_timestamp()
    WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND subject_id=$3
      AND mechanism_key=$4 AND subject_kind='message' AND status='running'
      AND lease_expires_at > clock_timestamp()
      AND (prepared_payload IS NULL OR (prepared_payload=$5 AND cost=$6))
";

const SETTLE: &str = "
    UPDATE public.dream_receipts SET status='success', result_count=$5, last_error=NULL,
           lease_token=NULL, lease_owner=NULL, lease_expires_at=NULL, updated_at=clock_timestamp()
    WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND subject_id=$3
      AND mechanism_key=$4 AND subject_kind='message' AND status='running'
      AND lease_expires_at > clock_timestamp() AND prepared_payload IS NOT NULL
";

const FAIL_CURRENT: &str = "
    UPDATE public.dream_receipts SET status='error', last_error=$5,
           lease_token=NULL, lease_owner=NULL, lease_expires_at=NULL, updated_at=clock_timestamp()
    WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND subject_id=$3
      AND mechanism_key=$4 AND subject_kind='message' AND status='running'
      AND lease_expires_at > clock_timestamp() AND prepared_payload IS NULL
";

#[cfg(test)]
#[path = "topic_message_claim_tests.rs"]
mod postgres_tests;
