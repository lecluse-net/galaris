//! Complete the deterministic known-address subset of Contact discovery.
//! An unfamiliar receipt is never classified or claimed by this worker.

use galaris_database::{
    Connection, Error, PgConnection, Postgres, Row, Transaction, query, query_scalar,
};
use galaris_memory::contact_email::canonicalize;
use serde_json::{Value, json};

use crate::capture::{self, Preparation};

type Tx<'a> = Transaction<'a, Postgres>;

// The historical writer takes this advisory key before applying a claim or
// changing the private directory (see app.contact.directory).
const DIRECTORY_LOCK: i32 = 38172;
const MAX_ATTEMPTS: i32 = 5;
const MAX_BATCH: i64 = 50;
const MAX_DIRECTORY: usize = 500;

pub struct Candidate {
    id: String,
    agent: i32,
}

impl Candidate {
    /// Opaque cursor. Start from the beginning after an empty page.
    pub fn cursor(&self) -> &str {
        &self.id
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Deferred,
}

/// A bounded work list, not a reservation. The iterator must advance past
/// deferred candidates instead of repeatedly polling the same prefix.
pub async fn due(
    db: &mut PgConnection,
    after: Option<&str>,
    limit: u16,
) -> Result<Vec<Candidate>, Error> {
    query(
        "SELECT j.id::text, j.agent_id FROM public.contact_discovery_jobs j
          WHERE ($1::text IS NULL OR j.id > $1::text::uuid) AND j.deleted_at IS NULL
            AND j.source_kind='conversation_round' AND j.coordinate->>'type'='email'
            AND j.attempts<$2
            AND ((j.status IN ('pending','retry') AND j.available_at<=clock_timestamp())
              OR (j.status='running' AND j.lease_expires_at<=clock_timestamp()))
          ORDER BY j.id LIMIT $3",
    )
    .bind(after)
    .bind(MAX_ATTEMPTS)
    .bind(i64::from(limit).min(MAX_BATCH))
    .try_map(|row| {
        Ok(Candidate {
            id: row.try_get("id")?,
            agent: row.try_get("agent_id")?,
        })
    })
    .fetch_all(db)
    .await
}

/// One transaction from verification through receipt completion. There is
/// no external call or additional lease to checkpoint. An older valid lease
/// remains the older worker's property until it expires.
pub async fn complete_known(
    db: &mut PgConnection,
    candidate: &Candidate,
) -> Result<Outcome, Error> {
    let mut tx = db.begin().await?;
    let outcome = complete(&mut tx, candidate).await?;
    tx.commit().await?;
    Ok(outcome)
}

async fn complete(tx: &mut Tx<'_>, candidate: &Candidate) -> Result<Outcome, Error> {
    let locked: bool = query_scalar("SELECT pg_try_advisory_xact_lock($1,$2)")
        .bind(DIRECTORY_LOCK)
        .bind(candidate.agent)
        .fetch_one(&mut **tx)
        .await?;
    if !locked {
        return Ok(Outcome::Deferred);
    }
    let Some(job) = query(
        "SELECT j.source_ref, j.observation_key, j.coordinate FROM public.contact_discovery_jobs j
          WHERE j.id=$1::text::uuid AND j.agent_id=$2 AND j.source_kind='conversation_round'
            AND j.deleted_at IS NULL AND j.attempts<$3
            AND ((j.status IN ('pending','retry') AND j.available_at<=clock_timestamp())
              OR (j.status='running' AND j.lease_expires_at<=clock_timestamp()))
          FOR UPDATE OF j SKIP LOCKED",
    )
    .bind(&candidate.id)
    .bind(candidate.agent)
    .bind(MAX_ATTEMPTS)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Outcome::Deferred);
    };

    let round: &str = job.try_get("source_ref")?;
    let Some(current) = source(tx, candidate.agent, round).await? else {
        return Ok(Outcome::Deferred);
    };
    let Preparation::Observations(prepared) = capture::prepare(&mut **tx, &[current]).await? else {
        return Ok(Outcome::Deferred);
    };
    let coordinate: Value = job.try_get("coordinate")?;
    let Some(email) = prepared.verified_email(round, job.try_get("observation_key")?, &coordinate)
    else {
        return Ok(Outcome::Deferred);
    };
    let Some(contact) = known_email(tx, candidate.agent, email).await? else {
        return Ok(Outcome::Deferred);
    };

    let prepared = json!({
        "action": "known",
        "contact_item_id": contact,
        "expected_contact_fingerprint": null,
        "expected_directory_fingerprint": null,
        "owner": null,
        "decision": {},
    });
    let changed = query(
        "UPDATE public.contact_discovery_jobs
            SET status='success', contact_item_id=$2::text::uuid, prepared=$3,
                attempts=attempts+1, lease_token=NULL, lease_expires_at=NULL, last_error=NULL, updated_at=now()
          WHERE id=$1::text::uuid",
    )
    .bind(&candidate.id)
    .bind(contact)
    .bind(prepared)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(Error::Protocol("Contact discovery claim was lost".into()));
    }
    Ok(Outcome::Completed)
}

async fn source(tx: &mut Tx<'_>, agent: i32, round: &str) -> Result<Option<String>, Error> {
    if !capture::canonical_round(round) {
        return Ok(None);
    }
    query_scalar(
        "SELECT m.text FROM public.conversation_rounds rr
           JOIN public.messenger_rooms r ON r.id=rr.room_id AND r.deleted_at IS NULL
           JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=$2
           JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
           JOIN public.services s ON s.id=c.service_id AND s.code='chat'
           JOIN public.users u ON u.id=rr.requester_user_id AND u.is_active
           JOIN public.conversation_round_messages l ON l.round_id=rr.id AND l.role='input'
           JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.id
                AND m.connection_id=c.id AND m.service_id=s.id AND m.requester_user_id=u.id
           JOIN public.messenger_users person ON person.id=m.sender_messenger_user_id AND person.id=m.messenger_user_id
                AND person.galaris_user_id=u.id AND person.external_id='user:'||u.id::text
                AND person.service_id=s.id AND NOT person.is_ai
                AND person.deleted_at IS NULL
           JOIN public.messenger_room_users member ON member.room_id=r.id AND member.user_id=person.id
                AND member.role='owner'
          WHERE rr.id=$1::text::uuid AND rr.driver_code='internal' AND NOT rr.response_only
            AND rr.voice_session_id IS NULL AND rr.contact_permission_key IS NULL AND NOT rr.contact_authorization_pending
            AND r.kind='direct' AND r.conversation_type='text' AND m.deleted_at IS NULL
            AND m.status='admitted' AND m.platform='internal' AND m.direction='inbound'
            AND m.metadata->'standalone_conversation_text'->'capture'='true'::jsonb
            AND octet_length(m.text)<=65534
            AND NOT EXISTS(SELECT FROM public.conversation_round_messages extra
                            WHERE extra.round_id=rr.id AND extra.role='input' AND extra.message_id<>m.id)
            AND NOT EXISTS(SELECT FROM public.llm_user_budgets b WHERE b.user_id=u.id
                              AND (b.session_limit IS NOT NULL OR b.weekly_limit IS NOT NULL
                                   OR b.monthly_limit IS NOT NULL))
          FOR SHARE OF rr,r,c,a,u,l,m,person,member",
    )
    .bind(round)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
}

async fn known_email(tx: &mut Tx<'_>, agent: i32, email: &str) -> Result<Option<String>, Error> {
    let directory = query(
        "SELECT m.id::text, i.external_id FROM public.memory_contact_identities i
           JOIN public.memory_items m ON m.id=i.contact_item_id AND m.owner_agent_id=i.owner_agent_id
          WHERE i.owner_agent_id=$1 AND i.identity_kind='messenger' AND i.namespace='mail'
            AND m.deleted_at IS NULL AND m.source_managed AND m.managed_source_kind='messenger_contact'
          ORDER BY i.id LIMIT $2 FOR SHARE OF i,m",
    )
    .bind(agent)
    .bind(MAX_DIRECTORY as i64 + 1)
    .fetch_all(&mut **tx)
    .await?;
    if directory.len() > MAX_DIRECTORY {
        return Ok(None);
    }
    let mut known = None;
    let mut exact = false;
    for row in directory {
        let address: &str = row.try_get("external_id")?;
        if canonicalize(address).as_deref() == Some(email) {
            let id: String = row.try_get("id")?;
            if known.as_ref().is_some_and(|earlier| earlier != &id) {
                return Ok(None);
            }
            exact |= address == email;
            known = Some(id);
        }
    }
    // The byte-exact installed identity is protected by the unique roster
    // index through commit. A legacy alias alone would not block another
    // normal writer from inserting the normalized identity concurrently.
    Ok(known.filter(|_| exact))
}

#[cfg(test)]
#[path = "discovery_worker_tests.rs"]
mod postgres_tests;
