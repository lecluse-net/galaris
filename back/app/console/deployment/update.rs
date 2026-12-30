//! Recheck the authorized Console account under the shared deployment locks.
use super::*;
pub(super) use crate::app::console::accounts::ReleaseTarget as Target;

fn changed() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Console editor configuration changed")
}

impl Target {
    /// Same lock order as Console administration. Bind each phase to the
    /// active account observed during enumeration, including its original agent.
    pub(super) async fn lock<'a>(
        &self,
        state: &'a AppState,
        id: i32,
    ) -> Result<
        (
            Transaction<'a, Postgres>,
            connection::runtime::ConnectionValues,
        ),
        ApiError,
    > {
        let mut tx = state.pool.begin().await?;
        if self.id != id || !connection::capabilities::lock_service(&mut tx, self.service).await? {
            return Err(changed());
        }
        let values = connection::runtime::lock_console_account(&mut tx, id, self.agent, self.service)
            .await?
            .ok_or_else(changed)?;
        Ok((tx, values))
    }

    pub(super) fn recheck(&self, current: Option<&StoredKey>) -> Result<(), ApiError> {
        if current.map(|key| key.id) != self.active {
            return Err(changed());
        }
        Ok(())
    }
}
