//! A diagnostic owns a single account snapshot and uses no database handle
//! during SSH. The caller must compare a fresh binding before exposing it.
use super::*;
use crate::app::console::{native, transport};
use sqlx::{Postgres, Transaction};

pub(crate) struct Probe {
    account: BoundConsole,
    installation: Option<native::Installation>,
    pub binding: [u8; 32],
}

impl Probe {
    pub(crate) async fn from_account(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        (service, connection): (i32, i32),
    ) -> Result<Self, CommandError> {
        let account = BoundConsole::resolve(tx, connection, agent, key)
            .await
            .map_err(|error| match error {
                ConsoleError::Storage => CommandError::Storage,
                _ => CommandError::Forbidden,
            })?;
        let installation = native::active_in(tx, connection, &account.credentials, Some(key))
            .await
            .map_err(|_| CommandError::Storage)?;
        let identity = installation.as_ref().map(native::Installation::identity);
        let scope =
            serde_json::to_vec(&(agent, service, connection, &account.fingerprint, identity))
                .map_err(|_| CommandError::Storage)?;
        Ok(Self {
            account,
            installation,
            binding: key.authenticate(b"galaris-console-status/v1:", &scope),
        })
    }
    pub(crate) async fn inspect(self) -> Value {
        json!(transport::status(self.account.credentials, self.installation).await)
    }
}
