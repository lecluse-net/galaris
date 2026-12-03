use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_params::ParameterEncryption;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};

const OWNER_LOCK: i32 = 0x4D4350;
const LABEL: &str = "managed runtime (system)";
const INCONSISTENT: &str = "The managed-runtime MCP token is inconsistent";

/// A local credential for the caller's managed runtime. The bearer has no
/// formatting or serialization interface and does not itself grant run access.
pub struct SystemToken {
    id: i32,
    agent_id: i32,
    bearer: String,
}

impl SystemToken {
    pub fn id(&self) -> i32 {
        self.id
    }

    pub fn agent_id(&self) -> i32 {
        self.agent_id
    }

    pub fn bearer(&self) -> &str {
        &self.bearer
    }
}

fn hash(bearer: &str) -> String {
    format!("{:x}", Sha256::digest(bearer.as_bytes()))
}

/// Preserve an active hidden identity or create one when absent. The caller
/// owns the transaction and must commit before distributing a new credential.
/// This neither authenticates an MCP request nor issues per-run authority.
pub async fn ensure_system_token(
    tx: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    encryption: &ParameterEncryption,
) -> Result<SystemToken, Error> {
    // Share the lock with the historical ensure, rotate, and revoke paths,
    // including the case where no credential row exists yet.
    query("SELECT pg_catalog.pg_advisory_xact_lock($1,$2)")
        .bind(OWNER_LOCK)
        .bind(agent_id)
        .execute(&mut **tx)
        .await?;
    let active = query(
        "SELECT id,token_encrypted,token_hash FROM public.agent_mcp_tokens
         WHERE agent_id=$1 AND hidden AND enabled ORDER BY id LIMIT 2 FOR SHARE",
    )
    .bind(agent_id)
    .fetch_all(&mut **tx)
    .await?;

    let rejected = || Error::Protocol(INCONSISTENT.into());
    match active.as_slice() {
        [token] => {
            let ciphertext: &str = token.try_get("token_encrypted")?;
            let expected: &str = token.try_get("token_hash")?;
            let bearer = encryption
                .decrypt_credential(ciphertext)
                .map_err(|_| rejected())?;
            if bearer.is_empty() || hash(&bearer) != expected {
                return Err(rejected());
            }
            Ok(SystemToken {
                id: token.try_get("id")?,
                agent_id,
                bearer,
            })
        }
        [] => {
            let mut random = [0_u8; 48];
            SystemRandom::new().fill(&mut random).map_err(|_| {
                Error::Protocol("could not generate managed-runtime MCP credential".into())
            })?;
            let bearer = format!("mcp_{}", URL_SAFE_NO_PAD.encode(random));
            let ciphertext = encryption.fernet().encrypt(bearer.as_bytes());
            let digest = hash(&bearer);
            // This branch alone retires inactive predecessors. Visible tokens
            // and other agents' managed credentials are out of scope.
            query("DELETE FROM public.agent_mcp_tokens WHERE agent_id=$1 AND hidden")
                .bind(agent_id)
                .execute(&mut **tx)
                .await?;
            let id = query_scalar(
                "INSERT INTO public.agent_mcp_tokens
                    (agent_id,label,token_encrypted,token_hash,enabled,hidden)
                 VALUES ($1,$2,$3,$4,true,true) RETURNING id",
            )
            .bind(agent_id)
            .bind(LABEL)
            .bind(ciphertext)
            .bind(digest)
            .fetch_one(&mut **tx)
            .await?;
            Ok(SystemToken {
                id,
                agent_id,
                bearer,
            })
        }
        _ => Err(rejected()),
    }
}

#[cfg(test)]
#[path = "system_token_tests.rs"]
mod tests;
