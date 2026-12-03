//! Claim deferred one-use authority under the same locks as its checks.

use galaris_agent::authorization::lock_manager;
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_task::deferred_authority::{self, Authority};
use serde::Deserialize;
use serde_json::Value;

use crate::function_policy::{self, Account, State};

const CONFIGURATION_REVISION: &str = include_str!("deferred_configuration.sql");

#[derive(Deserialize)]
pub(super) struct Proof {
    connection: i32,
    service: i32,
    context: String,
    name: String,
    configuration: String,
    configuration_revision: String,
    software: State,
    snapshot: Value,
    available: bool,
}

enum Decision {
    Current,
    Suspended,
    Changed,
    Retry,
}

pub(super) async fn claim(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    agent: i32,
    payload: &str,
    continuation: bool,
    proof: Option<Proof>,
) -> Result<&'static str, Error> {
    let Some(manager) = lock_manager(tx, agent).await? else {
        return Ok("unavailable");
    };
    let row = query(
        "SELECT status, dispatch_expected, dispatch_claimed_at IS NOT NULL AS claimed,
                (expires_at IS NULL OR expires_at > clock_timestamp()) AS unexpired,
                decision_source, approver_user_id, connection_id, service_id, capability_name,
                capability_kind, context_key, mode, policy_source,
                deferred_payload_fingerprint, configuration_fingerprint
         FROM public.service_action_authorizations
         WHERE id = $1::text::uuid AND agent_id = $2 FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok("closed");
    };
    let status: &str = row.try_get("status")?;
    if !(status == "executing" || (continuation && status == "completed"))
        || !row.try_get::<bool, _>("dispatch_expected")?
        || row.try_get::<bool, _>("claimed")? != continuation
    {
        return Ok("closed");
    }

    let admissible = row.try_get::<bool, _>("unexpired")?
        && row.try_get::<Option<&str>, _>("deferred_payload_fingerprint")? == Some(payload)
        && matches!(
            row.try_get::<Option<&str>, _>("decision_source")?,
            Some("human" | "runtime_policy")
        )
        && row.try_get::<i32, _>("approver_user_id")? == manager;

    let decision = if let Some(proof) = proof
        && admissible
        && row.try_get::<Option<i32>, _>("connection_id")? == Some(proof.connection)
        && row.try_get::<Option<i32>, _>("service_id")? == Some(proof.service)
        && row.try_get::<&str, _>("context_key")? == proof.context
        && row.try_get::<&str, _>("capability_name")? == proof.name
    {
        check_current(tx, agent, manager, &row, proof).await?
    } else {
        Decision::Changed
    };

    match decision {
        Decision::Changed => {
            if status == "executing" {
                query("UPDATE public.service_action_authorizations SET status = 'invalidated',
                    encrypted_arguments = NULL, finished_at = clock_timestamp() WHERE id = $1::text::uuid")
                    .bind(id).execute(&mut **tx).await?;
            }
            Ok("invalidated")
        }
        Decision::Retry => Ok("retry"),
        Decision::Suspended => Ok("suspended"),
        Decision::Current => {
            if !continuation {
                query("UPDATE public.service_action_authorizations SET dispatch_claimed_at = clock_timestamp()
                    WHERE id = $1::text::uuid").bind(id).execute(&mut **tx).await?;
            }
            Ok("current")
        }
    }
}

async fn check_current(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    manager: i32,
    row: &galaris_database::PgRow,
    proof: Proof,
) -> Result<Decision, Error> {
    let manager_active: Option<bool> =
        query_scalar("SELECT is_active FROM public.users WHERE id = $1 FOR SHARE")
            .bind(manager)
            .fetch_optional(&mut **tx)
            .await?;
    if manager_active != Some(true) {
        return Ok(Decision::Changed);
    }
    // The parent Service lock serializes changes to normal function overrides;
    // the account lock serializes disabling or repointing the exact connection.
    let service_present: Option<i32> =
        query_scalar("SELECT id FROM public.services WHERE id = $1 FOR SHARE")
            .bind(proof.service)
            .fetch_optional(&mut **tx)
            .await?;
    if service_present.is_none() {
        return Ok(Decision::Changed);
    }
    let account_present: Option<i32> = query_scalar(
        "SELECT id FROM public.connections WHERE id = $1 AND service_id = $2
         AND agent_id = $3 AND active FOR SHARE",
    )
    .bind(proof.connection)
    .bind(proof.service)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    if account_present.is_none() {
        return Ok(Decision::Changed);
    }
    let revision: Option<String> = query_scalar(CONFIGURATION_REVISION)
        .bind(proof.connection)
        .bind(proof.service)
        .fetch_optional(&mut **tx)
        .await?;
    if revision.as_deref() != Some(&proof.configuration_revision) {
        // A stale projection must neither start an effect nor invalidate it.
        // Re-read the live Service configuration before comparing the signature.
        return Ok(Decision::Retry);
    }
    if row.try_get::<&str, _>("configuration_fingerprint")? != proof.configuration {
        return Ok(Decision::Changed);
    }
    let Some(policy) = function_policy::committed(
        tx,
        Account {
            connection: proof.connection,
            service: proof.service,
            agent,
        },
        &proof.name,
        row.try_get("capability_kind")?,
        proof.software,
    )
    .await?
    else {
        return Ok(Decision::Changed);
    };
    if policy.state == State::Disabled
        || row.try_get::<&str, _>("mode")? != policy.state.label()
        || row.try_get::<&str, _>("policy_source")? != policy.source.label()
    {
        return Ok(Decision::Changed);
    }
    if let Some(task) = proof.context.strip_prefix("task:") {
        return Ok(
            match deferred_authority::verify(tx, task, agent, &proof.snapshot).await? {
                Authority::Current => Decision::Current,
                Authority::Suspended => Decision::Suspended,
                Authority::Changed => Decision::Changed,
            },
        );
    }
    Ok(if proof.available {
        Decision::Current
    } else {
        Decision::Suspended
    })
}
