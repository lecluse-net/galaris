//! Lab access is independent of inspection of real conversations or calls.
use super::*;
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) use crate::app::lab::tools::{LabChange, LabRead};

impl LabRead {
    pub(crate) async fn account(
        self,
        db: &mut Tx<'_>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        lock_active_manager(db, agent).await?;
        lock_internal_execute(db).await?;
        let (service, connection) = lock_native_account(db, agent, "lab").await?;
        require_enabled(db, service, connection, self.tool()).await?;
        if self.requires_sources() {
            Self::inspect(db, agent).await?
        }
        Ok((service, connection))
    }

    pub(crate) async fn inspect(db: &mut Tx<'_>, agent: i32) -> Result<(), InferenceError> {
        source_access(db, agent, false).await
    }
    pub(crate) async fn sources(db: &mut Tx<'_>, agent: i32) -> Result<bool, InferenceError> {
        match source_access(db, agent, true).await {
            Ok(()) => Ok(true),
            Err(InferenceError::Forbidden) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

async fn source_access(db: &mut Tx<'_>, agent: i32, discovery: bool) -> Result<(), InferenceError> {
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
