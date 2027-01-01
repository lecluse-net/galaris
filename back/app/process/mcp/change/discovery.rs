//! Discovery is prepared under the same settings locks as the approval.
//! Only the configured provider is reachable; dispatch releases the transaction.
use super::*;
use crate::{
    app::process::capabilities::external as adapter,
    core::{crypto::Encryption, params::lock_stored_values},
};
use sha2::{Digest, Sha256};

pub struct Discovery {
    engine: Option<adapter::Engine>,
    pub snapshot: Value,
}
impl Discovery {
    pub async fn prepare(
        tx: &mut Tx<'_>,
        key: &Encryption,
        args: &Value,
    ) -> Result<Self, CapabilityError> {
        let code = args["service_code"].as_str().unwrap_or_else(|| crate::app::process::capabilities::external::service_code()).trim();
        let service: i32 =
            crate::app::process::capabilities::engines::lock_by_code(tx, code)
                .await
                .map_err(database)?
                .ok_or(DENIED)?;
        let (engine, hash) = match code {
            code if adapter::supports(code) => {
                let rows = lock_stored_values(tx, adapter::keys().await.map_err(database)?.api)
                    .await
                    .map_err(database)?;
                let hash = format!(
                    "{:x}",
                    Sha256::digest(serde_json::to_vec(&rows).map_err(|_| CapabilityError::Storage)?)
                );
                (
                    Some(adapter::open(Some(key), &rows).await.ok_or(DENIED)?),
                    Some(hash),
                )
            }
            "galaris" | "fake" => (None, None),
            _ => return Err(DENIED),
        };
        Ok(Self {
            engine,
            snapshot: json!({"service":service,"code":code,"version":hash,"eligible":true}),
        })
    }
    pub async fn execute(self) -> Result<Value, CapabilityError> {
        let Some(engine) = self.engine else {
            return Ok(json!([]));
        };
        let entries = engine.discover.emit(()).await.map_err(|_| DENIED)?.map_err(|_| DENIED)?;
        let definitions: Vec<crate::app::process::external_discovery::Definition> = entries
            .into_iter()
            .map(|row| crate::app::process::external_discovery::Definition {
                engine_process_id: row.engine_process_id,
                label: row.label,
                description: None,
                active: row.active,
            })
            .collect();
        let result = json!(definitions);
        Ok(result)
    }
}
