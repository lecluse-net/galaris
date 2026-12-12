//! Provisioning of a managed runtime's hidden MCP principal. Synchronisation
//! is distinct from explicit rotation. A credential is never a per-run grant.
use crate::core::{http::ApiError, params::crypto::Encryption, user::random_token};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use subtle::ConstantTimeEq;

type Tx<'a> = Transaction<'a, Postgres>;

async fn lock(tx: &mut Tx<'_>, agent: i32) -> Result<(), ApiError> {
    // Shared namespace with Python. No token row exists on first provisioning.
    sqlx::query("SELECT pg_advisory_xact_lock($1,$2)")
        .bind(0x4d4350_i32)
        .bind(agent)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn ensure_system_token(
    pool: &PgPool,
    agent: i32,
    key: &Encryption,
) -> Result<String, ApiError> {
    provision(pool, agent, key, false).await
}

pub(crate) async fn rotate_system_token(
    pool: &PgPool,
    agent: i32,
    key: &Encryption,
) -> Result<String, ApiError> {
    provision(pool, agent, key, true).await
}

async fn provision(
    pool: &PgPool,
    agent: i32,
    key: &Encryption,
    rotate: bool,
) -> Result<String, ApiError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, agent).await?;
    sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(ApiError::internal)?;
    if !rotate {
        let tokens: Vec<(String, String)> = sqlx::query_as(
            "SELECT token_encrypted,token_hash FROM public.agent_mcp_tokens
            WHERE agent_id=$1 AND enabled AND hidden LIMIT 2 FOR SHARE",
        )
        .bind(agent)
        .fetch_all(&mut *tx)
        .await?;
        match tokens.as_slice() {
            [] => (),
            [(encrypted, digest)] => {
                let token = key.decrypt(encrypted).map_err(|_| ApiError::internal())?;
                if token.is_empty()
                    || !bool::from(
                        hex::encode(Sha256::digest(token.as_bytes()))
                            .as_bytes()
                            .ct_eq(digest.as_bytes()),
                    )
                {
                    return Err(ApiError::internal());
                }
                tx.commit().await?;
                return Ok(token);
            }
            _ => return Err(ApiError::internal()),
        }
    }
    remove(&mut tx, agent).await?;
    let token = format!("mcp_{}", random_token::<48>()?);
    sqlx::query("INSERT INTO public.agent_mcp_tokens(agent_id,label,token_encrypted,token_hash,enabled,hidden)
        VALUES($1,'managed runtime (system)',$2,$3,true,true)")
        .bind(agent).bind(key.encrypt(&token)).bind(hex::encode(Sha256::digest(token.as_bytes())))
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(token)
}

async fn remove(tx: &mut Tx<'_>, agent: i32) -> Result<u64, ApiError> {
    Ok(
        sqlx::query("DELETE FROM public.agent_mcp_tokens WHERE agent_id=$1 AND hidden")
            .bind(agent)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
    )
}

pub(crate) async fn revoke_system_tokens(pool: &PgPool, agent: i32) -> Result<u64, ApiError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, agent).await?;
    let count = remove(&mut tx, agent).await?;
    tx.commit().await?;
    Ok(count)
}

/// A principal lookup alone never authorizes invocation; the caller must
/// validate the run grant in the same transaction.
pub(crate) async fn authenticate(
    tx: &mut Tx<'_>,
    bearer: &str,
) -> Result<Option<(i32, i32)>, sqlx::Error> {
    managed_token(tx, bearer).await
}

pub(crate) async fn runtime_principal(
    db: &mut sqlx::PgConnection,
    headers: &axum::http::HeaderMap,
) -> Result<Option<(i32, i32)>, sqlx::Error> {
    let Some(token) = super::principal::bearer(headers) else {
        return Ok(None);
    };
    managed_token(db, token).await
}

async fn managed_token(
    tx: &mut sqlx::PgConnection,
    bearer: &str,
) -> Result<Option<(i32, i32)>, sqlx::Error> {
    if bearer.is_empty() || bearer.len() > 512 {
        return Ok(None);
    }
    sqlx::query_as(
        "SELECT t.agent_id,t.id FROM public.agent_mcp_tokens t
        JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
        WHERE t.enabled AND t.hidden AND t.token_hash=$1 FOR SHARE OF t,a",
    )
    .bind(hex::encode(Sha256::digest(bearer.as_bytes())))
    .fetch_optional(tx)
    .await
}

pub(crate) enum RuntimeIdentity {
    Direct,
    Managed(i32),
    Unavailable,
}

/// A disabled, ambiguous or corrupted principal cannot downgrade the
/// execution protocol to an independent text completion.
pub(crate) async fn identity(
    tx: &mut Tx<'_>,
    agent: i32,
    key: Option<&Encryption>,
) -> Result<RuntimeIdentity, sqlx::Error> {
    let tokens=sqlx::query_as::<_,(i32,bool,String,String)>("SELECT id,enabled,token_encrypted,token_hash FROM public.agent_mcp_tokens WHERE agent_id=$1 AND hidden ORDER BY id LIMIT 2 FOR SHARE")
        .bind(agent).fetch_all(&mut **tx).await?;
    Ok(match tokens.as_slice() {
        [] => RuntimeIdentity::Direct,
        [(token, true, cipher, digest)]
            if key
                .and_then(|k| k.decrypt(cipher).ok())
                .is_some_and(|secret| {
                    !secret.is_empty()
                        && bool::from(
                            hex::encode(Sha256::digest(secret.as_bytes()))
                                .as_bytes()
                                .ct_eq(digest.as_bytes()),
                        )
                }) =>
        {
            RuntimeIdentity::Managed(*token)
        }
        _ => RuntimeIdentity::Unavailable,
    })
}
