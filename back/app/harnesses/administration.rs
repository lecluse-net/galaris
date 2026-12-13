//! Public projections for a target already locked by delegated AgentAdmin.
//! The caller rechecks the delegation and manager's current permissions in
//! the same transaction, including WORK_EDIT for the blockers projection.
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use super::{
    ExecutionHost,
    catalogue::{self, SelectionError},
};
use crate::app::{harness::contracts::InferenceError, work};

pub(crate) async fn get_admin_harness(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    manager: i32,
    global: bool,
    encryption_configured: bool,
) -> Result<Value, InferenceError> {
    let scope = catalogue::Scope {
        user_id: manager,
        global,
    };
    catalogue::selection(
        tx,
        encryption_configured,
        scope,
        agent_id,
        ExecutionHost::Native,
    )
    .await
    .map(|s| s.administration())
    .map_err(|error| match error {
        SelectionError::Database(_) => InferenceError::Storage,
        SelectionError::NotVisible => InferenceError::Forbidden,
        SelectionError::Inconsistent | SelectionError::MissingHarness => {
            InferenceError::Unavailable("Harness assignment is unavailable.")
        }
    })
}

pub(crate) async fn get_agent_work_blockers(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Value, InferenceError> {
    work::harness_blockers(tx, agent_id)
        .await
        .map(|blockers| blockers.for_agent_admin(agent_id))
        .map_err(|_| InferenceError::Storage)
}

pub(crate) enum DriverChoice {
    Endpoint(uuid::Uuid),
    Embedded(String),
}

/// The caller has locked the delegation and target. Keep the selection and
/// its public receipt inside the Work effect transaction, including rollback
/// if the selected runtime cannot actually execute.
pub(crate) async fn change_admin_harness(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    manager: i32,
    global: bool,
    choice: DriverChoice,
    encryption: &crate::core::params::crypto::Encryption,
) -> Result<Value, InferenceError> {
    use super::changes::{self, Choice, Error};
    use sqlx::Acquire;
    let mut savepoint = tx.begin().await.map_err(|_| InferenceError::Storage)?;
    let choice = match choice {
        DriverChoice::Endpoint(harness_id) => Choice::Endpoint { harness_id },
        DriverChoice::Embedded(driver_code) => Choice::Embedded { driver_code },
    };
    let external = matches!(choice, Choice::Endpoint { .. });
    let claude = matches!(&choice,Choice::Embedded{driver_code} if driver_code=="claude_embedded");
    let scope = catalogue::Scope {
        user_id: manager,
        global,
    };
    changes::select(&mut savepoint, scope, manager, agent, choice)
        .await
        .map_err(|err| match err {
            Error::Database(_) => InferenceError::Storage,
            Error::Forbidden | Error::AgentMissing => InferenceError::Forbidden,
            Error::Blocked => {
                InferenceError::Unavailable("Open Work prevents changing this Harness.")
            }
            Error::Conflict | Error::InvalidDriver | Error::Disabled | Error::HarnessMissing => {
                InferenceError::Unavailable("This Harness selection is unavailable.")
            }
        })?;
    if (external
        && super::external::resolve(&mut savepoint, agent, Some(encryption))
            .await
            .map_err(|_| InferenceError::Storage)?
            .is_none())
        || (claude
            && !super::configuration::execution_drivers(true)
                .iter()
                .any(|d| d.name == "claude_embedded" && d.available))
    {
        return Err(InferenceError::Unavailable(
            "The selected Harness is unavailable.",
        ));
    }
    let mut result = get_admin_harness(&mut savepoint, agent, manager, global, true).await?;
    result["operation_status"] = Value::from("completed");
    savepoint
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(result)
}
