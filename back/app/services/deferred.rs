//! Durable one-action permits for deferred MCP effects. A row is a receipt of
//! a decision, not a substitute for rechecking the live policy and context.
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::core::params::crypto::Encryption;

const DOMAIN: &[u8] = b"galaris-action-v1:";
const LIMIT: usize = 1_048_576;

/// Recover a deferred tool's context under its action lock. The caller
/// must still validate the complete live scope before any effect.
pub(crate) async fn lock_context_key(
    db: &mut PgConnection,
    id: Uuid,
    agent: i32,
    name: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT context_key FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2
          AND capability_name=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .bind(name)
    .fetch_optional(db)
    .await
}

pub(crate) async fn principal_origin(
    db: &mut PgConnection,
    permit: Uuid,
    agent: i32,
    name: &str,
) -> Result<Option<(String, Option<i32>, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT context_key,service_id,connection_id FROM public.service_action_authorizations
         WHERE id=$1 AND agent_id=$2 AND source='mcp' AND capability_kind='tool'
           AND capability_name=$3 AND runtime='internal' AND runtime_grant_id IS NULL
           AND runtime_grant_ref IS NULL",
    )
    .bind(permit)
    .bind(agent)
    .bind(name)
    .fetch_optional(db)
    .await
}

/// Bind a deferred Lab effect to the exact decision, current owner, agent
/// revision and connection. The caller also checks the live mode and source.
pub(crate) async fn lock_lab_approval(
    db: &mut PgConnection,
    id: Uuid,
    agent: i32,
    user: i32,
    name: &str,
) -> Result<Option<(i32, i32, bool, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.connection_id,r.service_id,r.mode='enabled',r.policy_source
         FROM public.service_action_authorizations r
         JOIN public.agents a ON a.id=r.agent_id AND a.user_id=r.approver_user_id
           AND a.authorization_version=r.policy_version AND a.deleted_at IS NULL
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=a.id
           AND c.service_id=r.service_id
         JOIN public.services s ON s.id=r.service_id AND s.code='lab'
         WHERE r.id=$1 AND r.agent_id=$2 AND r.approver_user_id=$3 AND r.status='executing'
           AND r.capability_name=$4 AND r.source='mcp' AND r.runtime='internal'
           AND r.capability_kind='tool' AND r.decided_at IS NOT NULL AND r.claimed_at IS NOT NULL
           AND ((r.mode='ask' AND r.decision_source='human')
                OR (r.mode='enabled' AND r.policy_source='connection' AND r.decision_source IN ('human','policy')))
           AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp()) FOR SHARE OF r,a,c",
    )
    .bind(id)
    .bind(agent)
    .bind(user)
    .bind(name)
    .fetch_optional(db)
    .await
}

#[derive(Debug)]
pub(crate) enum Error {
    Closed,
    InvalidSnapshot,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Bind,
    Dispatch,
    Continue,
}

#[derive(Clone, Copy)]
pub(crate) struct Function<'a> {
    pub service: &'a str,
    pub name: &'a str,
    pub default_mode: &'a str,
}

/// Produced by the runtime from its locked, live context, effective
/// parameters and registered tool metadata. Never deserialize from a tool call.
pub(crate) struct Context<'a> {
    pub runtime: &'a str,
    pub context_key: &'a str,
    pub runtime_grant: Option<Uuid>,
    pub configuration: &'a Value,
}

#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub agent: i32,
    pub function: Function<'a>,
    pub context: &'a Context<'a>,
}

#[derive(sqlx::FromRow)]
struct Stored {
    approver_user_id: i32,
    policy_version: i32,
    service_id: Option<i32>,
    connection_id: Option<i32>,
    runtime_grant_id: Option<Uuid>,
    runtime_grant_ref: Option<String>,
    mode: String,
    policy_source: String,
    status: String,
    decision_source: Option<String>,
    claimed: bool,
    dispatch_expected: bool,
    dispatched: bool,
    unexpired: bool,
    configuration_fingerprint: String,
    deferred_payload_fingerprint: Option<String>,
}

async fn read(
    db: &mut Transaction<'_, Postgres>,
    id: Uuid,
    scope: Scope<'_>,
) -> Result<Stored, Error> {
    sqlx::query_as(
        "SELECT approver_user_id, policy_version, service_id, connection_id, runtime_grant_id, runtime_grant_ref,
                mode, policy_source, status, decision_source, dispatch_expected, configuration_fingerprint,
                deferred_payload_fingerprint, claimed_at IS NOT NULL AS claimed,
                dispatch_claimed_at IS NOT NULL AS dispatched,
                (expires_at IS NULL OR expires_at>clock_timestamp()) AS unexpired
         FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2 AND source='mcp'
            AND capability_kind='tool' AND capability_name=$3 AND runtime=$4 AND context_key=$5
         FOR UPDATE",
    )
    .bind(id)
    .bind(scope.agent)
    .bind(scope.function.name)
    .bind(scope.context.runtime)
    .bind(scope.context.context_key)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(Error::Closed)
}

#[derive(sqlx::FromRow)]
struct Live {
    manager: i32,
    version: i32,
    service: i32,
    connection: i32,
    local_mode: Option<String>,
    global_mode: Option<String>,
}

async fn lock_live(db: &mut Transaction<'_, Postgres>, scope: Scope<'_>) -> Result<Live, Error> {
    let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code=$1 FOR SHARE")
        .bind(scope.function.service)
        .fetch_optional(&mut **db)
        .await?
        .ok_or(Error::Closed)?;
    // Service writers use a conflicting parent lock before changing the
    // presence or value of a function override.
    let mut candidates: Vec<Live> = sqlx::query_as(
        "SELECT a.user_id AS manager, a.authorization_version AS version, c.service_id AS service,
                c.id AS connection, local.mode AS local_mode, global.mode AS global_mode
         FROM public.agents a
         JOIN public.users u ON u.id=a.user_id AND u.is_active
         JOIN public.connections c ON c.agent_id=a.id AND c.service_id=$2 AND c.active
         LEFT JOIN LATERAL (
             SELECT COALESCE(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) AS mode
             FROM public.connection_function_state
             WHERE connection_id=c.id AND capability_kind='tool' AND function_name=$3 FOR SHARE
         ) local ON true
         LEFT JOIN LATERAL (
             SELECT COALESCE(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END) AS mode
             FROM public.service_function_state
             WHERE service_id=c.service_id AND capability_kind='tool' AND function_name=$3 FOR SHARE
         ) global ON true
         WHERE a.id=$1 AND a.deleted_at IS NULL ORDER BY c.id LIMIT 2 FOR SHARE OF a,u,c",
    )
    .bind(scope.agent)
    .bind(service)
    .bind(scope.function.name)
    .fetch_all(&mut **db)
    .await?;
    if candidates.len() != 1 {
        return Err(Error::Closed);
    }
    Ok(candidates.remove(0))
}

fn canonical(value: &Value) -> Result<String, Error> {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    let encoded = serde_json::to_string(&sorted).map_err(|_| Error::InvalidSnapshot)?;
    if encoded.len() > LIMIT {
        return Err(Error::InvalidSnapshot);
    }
    Ok(encoded)
}

/// The prefix, key spelling and UTF-8 compact JSON match the service journal.
fn fingerprint(encryption: &Encryption, value: &Value) -> Result<String, Error> {
    Ok(hex::encode(
        encryption.authenticate(DOMAIN, canonical(value)?.as_bytes()),
    ))
}

fn matches(value: &str, expected: Option<&str>) -> bool {
    expected.is_some_and(|expected| bool::from(value.as_bytes().ct_eq(expected.as_bytes())))
}

/// Verify an existing deferred payload when replaying a receipt. This does
/// not claim dispatch or grant permission to execute a new effect.
pub(crate) fn matches_payload(
    encryption: &Encryption,
    payload: &Value,
    expected: Option<&str>,
) -> bool {
    fingerprint(encryption, payload).is_ok_and(|digest| matches(&digest, expected))
}

fn approved_phase(row: &Stored, phase: Phase) -> bool {
    row.claimed
        && row.unexpired
        && match row.decision_source.as_deref() {
            Some("human" | "runtime_policy") => true,
            Some("policy") => row.mode == "enabled" && row.policy_source == "connection",
            _ => false,
        }
        && match phase {
            Phase::Bind => {
                row.status == "executing"
                    && !row.dispatch_expected
                    && !row.dispatched
                    && row.deferred_payload_fingerprint.is_none()
            }
            Phase::Dispatch => {
                row.status == "executing" && row.dispatch_expected && !row.dispatched
            }
            Phase::Continue => {
                matches!(row.status.as_str(), "executing" | "completed")
                    && row.dispatch_expected
                    && row.dispatched
            }
        }
}

/// Register or consume the permit only inside the operation owner's transaction.
/// Detached continuations must revalidate their live context before calling this
/// with `Continue`. No value supplied by an untrusted client can create a permit.
pub(crate) async fn check_in(
    db: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    id: Uuid,
    scope: Scope<'_>,
    payload: &Value,
    phase: Phase,
) -> Result<(), Error> {
    let live = lock_live(db, scope).await?;
    let row = read(db, id, scope).await?;
    let (mode, source) = match (live.local_mode.as_deref(), live.global_mode.as_deref()) {
        (Some(mode), _) => (mode, "connection"),
        (None, Some(mode)) => (mode, "tool"),
        (None, None) => (scope.function.default_mode, "software"),
    };
    let grant_ref = scope.context.runtime_grant.map(|grant| grant.to_string());
    if !matches!(mode, "ask" | "enabled")
        || (mode == "ask" && row.decision_source.as_deref() != Some("human"))
        || !approved_phase(&row, phase)
        || row.approver_user_id != live.manager
        || row.policy_version != live.version
        || row.service_id != Some(live.service)
        || row.connection_id != Some(live.connection)
        || row.runtime_grant_id != scope.context.runtime_grant
        || row.runtime_grant_ref != grant_ref
        || row.mode != mode
        || row.policy_source != source
        || !matches(
            &fingerprint(encryption, scope.context.configuration)?,
            Some(&row.configuration_fingerprint),
        )
    {
        return Err(Error::Closed);
    }
    if let Some(grant) = scope.context.runtime_grant {
        let valid = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM public.runtime_run_grants g
             JOIN public.agent_mcp_tokens t ON t.id=g.token_id AND t.agent_id=g.agent_id AND t.enabled
             WHERE g.id=$1 AND g.agent_id=$2 AND g.context_key=$3 AND g.active
               AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp()) FOR SHARE OF g,t",
        )
        .bind(grant)
        .bind(scope.agent)
        .bind(scope.context.context_key)
        .fetch_optional(&mut **db)
        .await?;
        if valid != Some(true) {
            return Err(Error::Closed);
        }
    }
    let digest = fingerprint(encryption, payload)?;
    match phase {
        Phase::Bind => {
            sqlx::query(
                "UPDATE public.service_action_authorizations SET dispatch_expected=true,
                 deferred_payload_fingerprint=$2 WHERE id=$1",
            )
            .bind(id)
            .bind(digest)
            .execute(&mut **db)
            .await?;
        }
        Phase::Dispatch | Phase::Continue => {
            if !matches(&digest, row.deferred_payload_fingerprint.as_deref()) {
                return Err(Error::Closed);
            }
            if matches!(phase, Phase::Dispatch) {
                sqlx::query(
                    "UPDATE public.service_action_authorizations SET dispatch_claimed_at=clock_timestamp()
                     WHERE id=$1",
                )
                .bind(id)
                .execute(&mut **db)
                .await?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Outcome {
    Completed,
    Failed,
}

impl Outcome {
    fn status(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

/// Settling an existing receipt does not re-open an effect when authority has
/// since been revoked. A different payload cannot finish this action.
pub(crate) async fn finish_in(
    db: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    id: Uuid,
    scope: Scope<'_>,
    payload: &Value,
    receipt: &Value,
    outcome: Outcome,
) -> Result<(), Error> {
    let row = read(db, id, scope).await?;
    if !row.dispatch_expected
        || !matches(
            &fingerprint(encryption, payload)?,
            row.deferred_payload_fingerprint.as_deref(),
        )
    {
        return Err(Error::Closed);
    }
    if matches!(outcome, Outcome::Completed) && !row.dispatched {
        return Err(Error::Closed);
    }
    if row.status == outcome.status() {
        return Ok(());
    }
    if !matches!(row.status.as_str(), "executing" | "outcome_unknown") {
        return Err(Error::Closed);
    }
    write_receipt(db, encryption, id, receipt, outcome).await
}

/// Reconcile a callback using the permit stored by the operation owner at
/// launch. The worker checked the payload when claiming dispatch. Neither
/// the permit nor the agent may be taken from the callback body.
pub(crate) async fn reconcile_dispatch_in(
    db: &mut PgConnection,
    encryption: Option<&Encryption>,
    id: Uuid,
    agent: i32,
    receipt: &Value,
    outcome: Outcome,
) -> Result<(), Error> {
    let open = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.service_action_authorizations
         WHERE id=$1 AND agent_id=$2 AND dispatch_expected AND dispatch_claimed_at IS NOT NULL
           AND status IN ('executing','outcome_unknown') FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?;
    // A successful submission may already have stored the engine's original
    // receipt. A subsequent callback must never replace it, even on failure.
    if open.is_none() {
        return Ok(());
    }
    let encryption = encryption.ok_or(Error::InvalidSnapshot)?;
    write_receipt(db, encryption, id, receipt, outcome).await
}

async fn write_receipt(
    db: &mut PgConnection,
    encryption: &Encryption,
    id: Uuid,
    receipt: &Value,
    outcome: Outcome,
) -> Result<(), Error> {
    let encrypted = encryption.encrypt(&canonical(receipt)?);
    sqlx::query(
        "UPDATE public.service_action_authorizations SET status=$2, finished_at=clock_timestamp(),
         encrypted_arguments=NULL, encrypted_receipt=$3
         WHERE id=$1 AND status IN ('executing','outcome_unknown')",
    )
    .bind(id)
    .bind(outcome.status())
    .bind(encrypted)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
