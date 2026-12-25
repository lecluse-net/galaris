//! MCP credential lifecycle. The caller locks the agent and keeps its
//! transaction through issuance, revocation and approval invalidation.
use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use subtle::ConstantTimeEq;

use crate::core::{http::ApiError, params::crypto::Encryption, user::random_token};

#[derive(Serialize, FromRow)]
pub(super) struct Token {
    id: i32,
    agent_id: i32,
    label: Option<String>,
    pub(super) token: String,
    enabled: bool,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

impl Token {
    fn masked(mut self, key: &Encryption) -> Self {
        self.token = match key.decrypt(&self.token) {
            Ok(plain) if plain.is_ascii() && plain.len() > 20 => {
                format!("{}...{}", &plain[..8], &plain[plain.len() - 8..])
            }
            _ => "mcp_***...***".into(),
        };
        self
    }
}

pub(super) fn digest(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

pub(super) fn verified(key: &Encryption, encrypted: &str, hash: &str) -> Option<String> {
    let secret = key.decrypt(encrypted).ok()?;
    (!secret.is_empty() && bool::from(digest(&secret).as_bytes().ct_eq(hash.as_bytes())))
        .then_some(secret)
}

pub(super) enum Kind {
    Visible {
        label: Option<String>,
        enabled: bool,
    },
    #[cfg(test)]
    Managed,
}

/// Only issuance returns the clear credential. Management reads and changes
/// always produce a masked response, including an unchanged update.
pub(super) async fn issue(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
    kind: Kind,
) -> Result<Token, ApiError> {
    let (label, enabled, hidden) = match kind {
        Kind::Visible { label, enabled } => (label, enabled, false),
        #[cfg(test)]
        Kind::Managed => (Some("managed runtime (system)".into()), true, true),
    };
    let plain = format!("mcp_{}", random_token::<48>()?);
    let mut issued = sqlx::query_as::<_, Token>(
        "INSERT INTO public.agent_mcp_tokens(agent_id,label,token_encrypted,token_hash,enabled,hidden)
         VALUES($1,$2,$3,$4,$5,$6)
         RETURNING id,agent_id,label,''::text AS token,enabled,created_at",
    )
    .bind(agent)
    .bind(label)
    .bind(key.encrypt(&plain))
    .bind(digest(&plain))
    .bind(enabled)
    .bind(hidden)
    .fetch_one(db)
    .await?;
    issued.token = plain;
    Ok(issued)
}

pub(super) async fn list(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
) -> Result<Vec<Token>, sqlx::Error> {
    let tokens = sqlx::query_as::<_, Token>(
        "SELECT id,agent_id,label,token_encrypted AS token,enabled,created_at
         FROM public.agent_mcp_tokens WHERE agent_id=$1 AND NOT hidden ORDER BY created_at DESC,id DESC",
    )
    .bind(agent)
    .fetch_all(db)
    .await?;
    Ok(tokens.into_iter().map(|token| token.masked(key)).collect())
}

pub(super) async fn update(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
    id: i32,
    label: Option<String>,
    enabled: Option<bool>,
) -> Result<Option<Token>, sqlx::Error> {
    let row = sqlx::query_as::<_, Token>(
        "WITH visible AS MATERIALIZED (
            SELECT id,agent_id,label,token_encrypted AS token,enabled,created_at
            FROM public.agent_mcp_tokens WHERE id=$1 AND agent_id=$2 AND NOT hidden
            FOR NO KEY UPDATE
         ), changed AS (
            UPDATE public.agent_mcp_tokens t
            SET label=coalesce($3,v.label),enabled=coalesce($4,v.enabled)
            FROM visible v WHERE t.id=v.id AND (
                ($3 IS NOT NULL AND $3 IS DISTINCT FROM v.label)
                OR ($4 IS NOT NULL AND $4 IS DISTINCT FROM v.enabled))
            RETURNING t.id,t.agent_id,t.label,t.token_encrypted AS token,t.enabled,t.created_at
         )
         SELECT * FROM changed UNION ALL SELECT * FROM visible WHERE NOT EXISTS (SELECT FROM changed)",
    )
    .bind(id)
    .bind(agent)
    .bind(label)
    .bind(enabled)
    .fetch_optional(&mut *db)
    .await?;
    if row.as_ref().is_some_and(|token| !token.enabled) {
        // Even a repeated disable must invalidate outstanding authority.
        revoke(db, agent, id).await?;
    }
    Ok(row.map(|token| token.masked(key)))
}

pub(super) async fn remove(
    db: &mut PgConnection,
    agent: i32,
    id: i32,
) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query(
        "DELETE FROM public.agent_mcp_tokens WHERE id=$1 AND agent_id=$2 AND NOT hidden",
    )
    .bind(id)
    .bind(agent)
    .execute(&mut *db)
    .await?;
    if removed.rows_affected() == 0 {
        return Ok(false);
    }
    revoke(db, agent, id).await?;
    Ok(true)
}

async fn revoke(db: &mut PgConnection, agent: i32, id: i32) -> Result<(), sqlx::Error> {
    crate::app::services::revoke_contexts_in(db, agent, &[format!("principal:{id}")]).await?;
    Ok(())
}
