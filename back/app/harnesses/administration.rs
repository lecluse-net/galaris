//! Public projections for a target already locked by delegated AgentAdmin.
//! The caller rechecks the delegation and manager's current permissions in
//! the same transaction, including WORK_EDIT for the blockers projection.
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use super::catalogue::{self, SelectionError};
use crate::app::agent::directory::DirectoryError;
use super::execution_port::work;

pub(crate) async fn get_admin_harness(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    manager: i32,
    global: bool,
    encryption_configured: bool,
) -> Result<Value, DirectoryError> {
    let scope = catalogue::Scope {
        user_id: manager,
        global,
    };
    catalogue::selection(
        tx,
        encryption_configured,
        scope,
        agent_id,
    )
    .await
    .map(|s| s.administration())
    .map_err(|error| match error {
        SelectionError::Database(_) => DirectoryError::Storage,
        SelectionError::NotVisible => DirectoryError::Forbidden,
        SelectionError::Inconsistent | SelectionError::MissingHarness => {
            DirectoryError::Unavailable("Harness assignment is unavailable.")
        }
    })
}

pub(crate) async fn authorize_agent_work_blockers(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    result: &Value,
) -> Result<(), DirectoryError> {
    if work::HarnessBlockers::receipt_visible(tx, agent_id, result)
        .await
        .map_err(|_| DirectoryError::Storage)?
    {
        Ok(())
    } else {
        Err(DirectoryError::Forbidden)
    }
}

/// The caller has pinned management of this agent. Keep the receipt bound
/// to the same driver and assignment even if its display name has changed.
pub(crate) async fn authorize_harness_receipt(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    result: &Value,
) -> Result<(), DirectoryError> {
    let denied = DirectoryError::Forbidden;
    if result["agent_id"] != agent {
        return Err(denied);
    }
    let driver = result["driver_code"].as_str().ok_or(denied)?;
    let provider = result["provider_code"].as_str().ok_or(denied)?;
    let current = if result["internal"] == true {
        if !result["id"].is_null() || !result["harness_id"].is_null() || driver != provider {
            return Err(denied);
        }
        sqlx::query_scalar::<_, i32>(
            "SELECT a.id FROM public.agents a
             WHERE a.id=$1 AND a.deleted_at IS NULL AND a.agent_driver=$2
               AND NOT EXISTS (SELECT FROM public.agent_harnesses ah WHERE ah.agent_id=a.id)
             FOR SHARE OF a",
        )
        .bind(agent)
        .bind(driver)
        .fetch_optional(&mut **tx)
        .await
    } else {
        let id: uuid::Uuid = serde_json::from_value(result["id"].clone()).map_err(|_| denied)?;
        let endpoint: uuid::Uuid =
            serde_json::from_value(result["harness_id"].clone()).map_err(|_| denied)?;
        sqlx::query_scalar::<_, i32>(
            "SELECT a.id FROM public.agents a
             JOIN public.agent_harnesses ah ON ah.agent_id=a.id AND ah.harness_id=a.work_harness_id
             JOIN public.harnesses h ON h.id=ah.harness_id AND h.deleted_at IS NULL
             WHERE a.id=$1 AND a.deleted_at IS NULL AND a.agent_driver=$2 AND h.driver_code=$2
               AND ah.provider_code=$3 AND ah.id=$4 AND h.id=$5 FOR SHARE OF a,ah,h",
        )
        .bind(agent)
        .bind(driver)
        .bind(provider)
        .bind(id)
        .bind(endpoint)
        .fetch_optional(&mut **tx)
        .await
    };
    current
        .map_err(|_| DirectoryError::Storage)?
        .map(drop)
        .ok_or(denied)
}

pub(crate) async fn get_agent_work_blockers(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
) -> Result<Value, DirectoryError> {
    work::harness_blockers(tx, agent_id)
        .await
        .map(|blockers| blockers.for_agent_admin(agent_id))
        .map_err(|_| DirectoryError::Storage)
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
    encryption: &crate::core::crypto::Encryption,
) -> Result<Value, DirectoryError> {
    use super::changes::{self, Choice, Error};
    use sqlx::Acquire;
    let mut savepoint = tx.begin().await.map_err(|_| DirectoryError::Storage)?;
    let choice = match choice {
        DriverChoice::Endpoint(harness_id) => Choice::Endpoint { harness_id },
        DriverChoice::Embedded(driver_code) => Choice::Embedded { driver_code },
    };
    let external = matches!(choice, Choice::Endpoint { .. });
    let scope = catalogue::Scope {
        user_id: manager,
        global,
    };
    changes::select(&mut savepoint, scope, manager, agent, choice)
        .await
        .map_err(|err| match err {
            Error::Database(_) => DirectoryError::Storage,
            Error::Forbidden | Error::AgentMissing => DirectoryError::Forbidden,
            Error::Blocked => {
                DirectoryError::Unavailable("Open Work prevents changing this Harness.")
            }
            Error::Conflict | Error::InvalidDriver | Error::Disabled | Error::HarnessMissing => {
                DirectoryError::Unavailable("This Harness selection is unavailable.")
            }
        })?;
    if external
        && super::external::resolve(&mut savepoint, agent, Some(encryption))
            .await
            .map_err(|_| DirectoryError::Storage)?
            .is_none()
    {
        return Err(DirectoryError::Unavailable(
            "The selected Harness is unavailable.",
        ));
    }
    let mut result = get_admin_harness(&mut savepoint, agent, manager, global, true).await?;
    result["operation_status"] = Value::from("completed");
    savepoint
        .commit()
        .await
        .map_err(|_| DirectoryError::Storage)?;
    Ok(result)
}
