//! Discovery is prepared under the same settings locks as the approval.
//! Only the configured provider is reachable; dispatch releases the transaction.
use super::*;
use crate::{
    bridge::n8n,
    core::params::{crypto::Encryption, lock_stored_values},
};
use sha2::{Digest, Sha256};

pub(crate) struct Discovery {
    engine: Option<n8n::Engine>,
    pub(crate) snapshot: Value,
}
impl Discovery {
    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        key: &Encryption,
        args: &Value,
    ) -> Result<Self, InferenceError> {
        let code = args["service_code"].as_str().unwrap_or("n8n").trim();
        let service: i32 =
            sqlx::query_scalar("SELECT id FROM public.services WHERE code=$1 FOR SHARE")
                .bind(code)
                .fetch_optional(&mut **tx)
                .await
                .map_err(database)?
                .ok_or(DENIED)?;
        let (engine, hash) = match code {
            "n8n" => {
                let rows = lock_stored_values(tx, n8n::API_SETTINGS)
                    .await
                    .map_err(database)?;
                let hash = format!(
                    "{:x}",
                    Sha256::digest(serde_json::to_vec(&rows).map_err(|_| InferenceError::Storage)?)
                );
                (
                    Some(n8n::prepare_discovery(key, &rows).ok_or(DENIED)?),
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
    pub(crate) async fn execute(self) -> Result<Value, InferenceError> {
        let Some(engine) = self.engine else {
            return Ok(json!([]));
        };
        let entries = engine.sync_definitions().await.map_err(|_| DENIED)?;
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
        if result.to_string().len() > 900_000 {
            return Err(DENIED);
        }
        Ok(result)
    }
}
