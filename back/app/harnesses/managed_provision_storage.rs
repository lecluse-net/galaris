//! The existing AgentHarness row owns one native directory-creation journal.

use galaris_database::{Error, PgConnection, PgPool, Row, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{ColdCreation, QUEUE_PAGE_SIZE, Requester};

const MARKER: &str = "native_codex_creation";
const VERSION: u8 = 1;
const EMPTY_RUNTIME: &str = "provider_code='codex' AND harness_id IS NULL AND revision=1
    AND runtime_base_url IS NULL AND runtime_model IS NULL AND runtime_token_encrypted IS NULL
    AND last_error IS NULL";

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AgentWitness {
    pub id: i32,
    pub code: String,
    pub manager: i32,
    pub authorization_version: i32,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Slot {
    id: String,
    revision: i32,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    version: u8,
    slot: Slot,
    pub agent: AgentWitness,
    pub requester: Requester,
    pub manager_binding: String,
    operation_id: String,
    request_digest: String,
}

impl Identity {
    pub fn creation(&self) -> Option<ColdCreation> {
        let operation = Uuid::parse_str(&self.operation_id).ok()?;
        if operation.to_string() != self.operation_id {
            return None;
        }
        let creation = ColdCreation::new(&self.agent.code, operation)?;
        (creation.request_digest() == self.request_digest).then_some(creation)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Queued,
    Submitted,
    DirectoryCreated,
    NotSubmitted,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub identity: Identity,
    pub phase: Phase,
}

impl Journal {
    pub fn queued(
        slot: Slot,
        agent: AgentWitness,
        requester: Requester,
        manager_binding: String,
        creation: &ColdCreation,
    ) -> Self {
        Self {
            identity: Identity {
                version: VERSION,
                slot,
                agent,
                requester,
                manager_binding,
                operation_id: creation.operation_id().to_string(),
                request_digest: creation.request_digest().into(),
            },
            phase: Phase::Queued,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    native_codex_creation: Journal,
}

fn encode(journal: &Journal) -> Result<Value, Error> {
    serde_json::to_value(Envelope {
        native_codex_creation: journal.clone(),
    })
    .map_err(|_| Error::Protocol("invalid Harness creation journal".into()))
}

pub(super) async fn candidates(pool: &PgPool, after_agent: i32) -> Result<Vec<i32>, Error> {
    query_scalar(&format!(
        "SELECT agent_id FROM public.agent_harnesses
         WHERE agent_id>$1 AND lifecycle_status='provisioning' AND {EMPTY_RUNTIME}
           AND provider_metadata #>> '{{{MARKER},phase}}' IN ('queued','submitted')
           AND provider_metadata #>> '{{{MARKER},identity,version}}'='1'
         ORDER BY agent_id LIMIT $2"
    ))
    .bind(after_agent)
    .bind(QUEUE_PAGE_SIZE as i64)
    .fetch_all(pool)
    .await
}

pub(super) async fn agent(db: &mut PgConnection, id: i32) -> Result<Option<AgentWitness>, Error> {
    let row = query(
        "SELECT code,user_id,authorization_version FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND agent_driver='openai_messages' AND task_harness_id IS NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(AgentWitness {
            id,
            code: row.try_get("code")?,
            manager: row.try_get("user_id")?,
            authorization_version: row.try_get("authorization_version")?,
        })
    })
    .transpose()
}

/// Fingerprint the exact live origin and encrypted configuration, never the
/// plaintext key. These rows remain locked across the authority transition.
pub(super) async fn manager_binding(db: &mut PgConnection) -> Result<Option<String>, Error> {
    let params = query(
        "SELECT name,value FROM public.params
         WHERE name IN ('HARNESS_MANAGER_URL','HARNESS_MANAGER_SECRET','harness.codex.enabled')
         ORDER BY name FOR SHARE",
    )
    .fetch_all(&mut *db)
    .await?;
    if params.len() != 3 {
        return Ok(None);
    }
    let mut snapshot = Vec::with_capacity(params.len());
    for row in &params {
        let name: &str = row.try_get("name")?;
        let value: Option<&str> = row.try_get("value")?;
        if name == "harness.codex.enabled"
            && !matches!(
                value.unwrap_or("true").trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        {
            return Ok(None);
        }
        snapshot.push((name, value));
    }
    let policy = lock_operator_policy(db).await?;
    if let Some(policy) = &policy
        && policy.active
    {
        let Ok(restrictions) = serde_json::from_value::<Restrictions>(policy.policy.clone()) else {
            return Ok(None);
        };
        if restrictions
            .disabled_capabilities
            .iter()
            .any(|name| name == "restart")
        {
            return Ok(None);
        }
    }
    let encoded = serde_json::to_vec(&(snapshot, policy))
        .map_err(|_| Error::Protocol("invalid Harness manager settings".into()))?;
    Ok(Some(format!("{:x}", Sha256::digest(encoded))))
}

#[derive(Deserialize)]
struct Restrictions {
    #[serde(default)]
    disabled_capabilities: Vec<String>,
}

#[derive(Serialize)]
struct OperatorPolicy {
    id: String,
    revision: i32,
    active: bool,
    policy: Value,
}

async fn operator_policy(db: &mut PgConnection) -> Result<Option<OperatorPolicy>, Error> {
    let row = query(
        "SELECT id::text AS policy_id,revision,deleted_at IS NULL AS active,policy
         FROM public.harness_execution_configurations WHERE provider_code='codex' FOR SHARE",
    )
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(OperatorPolicy {
            id: row.try_get("policy_id")?,
            revision: row.try_get("revision")?,
            active: row.try_get("active")?,
            policy: row.try_get("policy")?,
        })
    })
    .transpose()
}

async fn lock_operator_policy(db: &mut PgConnection) -> Result<Option<OperatorPolicy>, Error> {
    if let Some(policy) = operator_policy(db).await? {
        return Ok(Some(policy));
    }
    // The configuration writer INSERTs the first revision without an
    // advisory lock. In the default (no row) case only, fence that insertion
    // until commit. NOWAIT surfaces contention rather than reordering writers.
    query("LOCK TABLE public.harness_execution_configurations IN SHARE MODE NOWAIT")
        .execute(&mut *db)
        .await?;
    operator_policy(db).await
}

pub(super) async fn pending_slot(db: &mut PgConnection, agent: i32) -> Result<Option<Slot>, Error> {
    let row = query(
        "SELECT id::text AS slot_id,revision FROM public.agent_harnesses
         WHERE agent_id=$1 AND lifecycle_status='absent'",
    )
    .bind(agent)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(Slot {
            id: row.try_get("slot_id")?,
            revision: row.try_get("revision")?,
        })
    })
    .transpose()
}

pub(super) async fn new_operation(db: &mut PgConnection) -> Result<Uuid, Error> {
    let raw: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(db)
        .await?;
    Uuid::parse_str(&raw).map_err(|_| Error::Protocol("invalid Harness creation UUID".into()))
}

/// This follows the exact locked pending preference owned by selection_write.
pub(super) async fn stage(db: &mut PgConnection, journal: &Journal) -> Result<bool, Error> {
    let identity = &journal.identity;
    let result = query(&format!(
        "UPDATE public.agent_harnesses SET lifecycle_status='provisioning',provider_metadata=$4
         WHERE id=$1::text::uuid AND agent_id=$2 AND revision=$3
           AND lifecycle_status='absent' AND {EMPTY_RUNTIME}"
    ))
    .bind(&identity.slot.id)
    .bind(identity.agent.id)
    .bind(identity.slot.revision)
    .bind(encode(journal)?)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub(super) async fn read(
    db: &mut PgConnection,
    agent: i32,
    lock: bool,
) -> Result<Option<Journal>, Error> {
    let suffix = if lock { " FOR UPDATE" } else { "" };
    let row = query(&format!(
        "SELECT id::text AS slot_id,revision,provider_metadata FROM public.agent_harnesses
         WHERE agent_id=$1 AND lifecycle_status='provisioning' AND {EMPTY_RUNTIME}
           AND provider_metadata ? '{MARKER}'{suffix}"
    ))
    .bind(agent)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let metadata: Value = row.try_get("provider_metadata")?;
    let Ok(Envelope {
        native_codex_creation: journal,
    }) = serde_json::from_value(metadata)
    else {
        return Ok(None);
    };
    let slot: &str = row.try_get("slot_id")?;
    let revision: i32 = row.try_get("revision")?;
    let identity = &journal.identity;
    if identity.version != VERSION
        || identity.slot.id != slot
        || identity.slot.revision != revision
        || identity.agent.id != agent
        || identity.creation().is_none()
        || journal.phase == Phase::NotSubmitted
    {
        return Ok(None);
    }
    Ok(Some(journal))
}

pub(super) async fn advance(
    db: &mut PgConnection,
    before: &Journal,
    phase: Phase,
) -> Result<bool, Error> {
    if !matches!(
        (before.phase, phase),
        (Phase::Queued, Phase::Submitted)
            | (
                Phase::Submitted,
                Phase::DirectoryCreated | Phase::NotSubmitted
            )
    ) {
        return Ok(false);
    }
    let mut after = before.clone();
    after.phase = phase;
    let identity = &before.identity;
    let result = query(&format!(
        "UPDATE public.agent_harnesses SET provider_metadata=$4,
             lifecycle_status=CASE WHEN $6 THEN 'error' ELSE lifecycle_status END,
             last_error=CASE WHEN $6 THEN 'The Harness manager did not verify directory creation' ELSE last_error END
         WHERE id=$1::text::uuid AND agent_id=$2 AND revision=$3 AND provider_metadata=$5
           AND lifecycle_status='provisioning' AND {EMPTY_RUNTIME}"
    ))
    .bind(&identity.slot.id)
    .bind(identity.agent.id)
    .bind(identity.slot.revision)
    .bind(encode(&after)?)
    .bind(encode(before)?)
    .bind(phase == Phase::NotSubmitted)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}
