//! Admission for the internal SSH Console account.
use super::*;
pub(crate) use crate::app::console::tools::{Operation, STATUS};

pub(crate) async fn require_execution(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
) -> Result<(), InferenceError> {
    let policy = load_for_execution(tx, driver)
        .await
        .map_err(|error| match error {
            ReadError::Database(_) => InferenceError::Storage,
            ReadError::InvalidStoredPolicy => InferenceError::Forbidden,
        })?;
    if ["execute", "console_execution"]
        .iter()
        .any(|name| policy.disabled_capabilities.contains(*name))
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

async fn account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(tx, agent).await?;
    require_execution(tx, "internal").await?;
    lock_native_account(tx, agent, "console").await
}

pub(crate) async fn status_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    let (service, connection) = account(tx, agent).await?;
    require_enabled(tx, service, connection, &STATUS).await?;
    Ok((service, connection))
}

/// Sealed Work receipts carry only a hash of the stored account. Changing
/// host, pin, credential, service schema or active release invalidates it.
pub(crate) async fn binding(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    let (service, connection) = account(tx, agent).await?;
    let binding = crate::app::console::account_binding(tx, agent, service, connection)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    Ok((service, connection, binding))
}

pub(crate) async fn probe(
    tx: &mut Transaction<'_, Postgres>,
    key: &crate::core::crypto::Encryption,
    agent: i32,
) -> Result<crate::app::console::Probe, InferenceError> {
    let account = status_account(tx, agent).await?;
    crate::app::console::Probe::from_account(tx, key, agent, account).await.map_err(command_error)
}

pub(crate) fn command_error(error: crate::app::console::CommandError) -> InferenceError {
    use crate::app::console::CommandError;
    match error {
        CommandError::Forbidden => InferenceError::Forbidden,
        CommandError::InvalidArguments => InferenceError::InvalidRequest(
            "Invalid Console command or session arguments.",
        ),
        CommandError::OutcomeUnknown => InferenceError::Unavailable(
            "SSH command outcome unknown. Inspect the original operation before retrying.",
        ),
        CommandError::Storage => InferenceError::Storage,
        CommandError::Cancelled => InferenceError::Cancelled,
    }
}
