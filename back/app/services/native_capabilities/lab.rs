//! Lab access is independent of inspection of real conversations or calls.
use super::*;
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) use crate::app::services::providers::lab::tools::{LabChange, LabRead};

pub(crate) async fn source_access(db: &mut Tx<'_>, agent: i32, discovery: bool) -> Result<(), InferenceError> {
    let (_, admin) = lock_native_account(db, agent, "service").await?;
    if local_management_scope(db, admin).await?.as_deref() != Some("all") {
        return Err(InferenceError::Forbidden);
    }
    if discovery {
        let (lab, connection) = lock_native_account(db, agent, "lab").await?;
        require_enabled(db, lab, connection, LabRead::SourceList.tool()).await?;
    }
    let (chat, connection) = lock_native_account(db, agent, "chat").await?;
    for name in ["chat_round_get", "voice_turn_get"] {
        require_enabled(db, chat, connection, &action(name, "", false)).await?;
    }
    let (service, connection) = lock_native_account(db, agent, "galaris").await?;
    for op in [Inspection::Call, Inspection::Calls] {
        require_enabled(db, service, connection, op.tool()).await?;
    }
    Ok(())
}
