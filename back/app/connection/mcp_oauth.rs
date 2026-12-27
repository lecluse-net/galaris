//! Access a stored MCP grant only on its bound account and resource.
//! A 401 clears just the token used on this request, not a newer grant or
//! the Calendar credentials that share this account.
use crate::core::params::crypto::Encryption;
use reqwest::{Url, header::HeaderValue};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

mod refresh;
pub(super) use refresh::request_grant;
#[derive(Clone)]
pub(crate) struct Lease {
    connection: i32,
    agent: i32,
    service: i32,
    saved: String,
    invalidated: String,
    expires_at: Option<f64>,
}

impl PartialEq for Lease {
    fn eq(&self, other: &Self) -> bool {
        (self.connection, self.agent, self.service, &self.saved)
            == (other.connection, other.agent, other.service, &other.saved)
    }
}
impl Eq for Lease {}

impl Lease {
    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        Sha256::digest(self.saved.as_bytes()).into()
    }

    pub(crate) fn live(&self) -> bool {
        self.expires_at
            .is_none_or(|expires| expires > chrono::Utc::now().timestamp() as f64 + 30.0)
    }
    pub(crate) async fn valid(&self, pool: &PgPool) -> bool {
        self.live()
            && sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.connection_oauth o
            JOIN public.connections c ON c.id=o.connection_id AND c.active
            JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
            WHERE o.connection_id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND o.\"grant\"=$4)",
            )
            .bind(self.connection)
            .bind(self.agent)
            .bind(self.service)
            .bind(&self.saved)
            .fetch_one(pool)
            .await
            .unwrap_or(false)
    }
    pub(crate) async fn invalidate(&self, pool: &PgPool) {
        if sqlx::query("UPDATE public.connection_oauth SET \"grant\"=$3 WHERE connection_id=$1 AND \"grant\"=$2")
            .bind(self.connection).bind(&self.saved).bind(&self.invalidated).execute(pool).await.is_err(){
            tracing::warn!("Failed to invalidate rejected MCP authorization");
        }
    }
}

pub(crate) async fn load(
    db: &mut PgConnection,
    key: &Encryption,
    connection: i32,
    agent: i32,
    service: i32,
    address: &str,
) -> Result<Option<(Lease, HeaderValue)>, sqlx::Error> {
    let Some(saved) = sqlx::query_scalar::<_, String>(
        "SELECT \"grant\" FROM public.connection_oauth
        WHERE connection_id=$1 AND \"grant\" IS NOT NULL FOR SHARE",
    )
    .bind(connection)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let valid = || {
        let url = Url::parse(address).ok()?;
        if url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path().starts_with("/api/services/desktop-mcp/")
            || !(url.scheme() == "https"
                || url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        {
            return None;
        }
        let mut grant: Value = serde_json::from_str(&key.decrypt(&saved).ok()?).ok()?;
        let expected = hex::encode(Sha256::digest(
            format!("{agent}:{service}:{address}").as_bytes(),
        ));
        if grant.get("purpose").is_some_and(|p| p != "mcp")
            || grant["binding"] != expected
            || grant["server_url"] != address
        {
            return None;
        }
        if grant["token"]
            .get("token_type")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("bearer")))
        {
            return None;
        }
        let value = grant["token"]["access_token"]
            .as_str()
            .filter(|v| !v.is_empty())?;
        let mut header = HeaderValue::from_str(&format!("Bearer {value}")).ok()?;
        header.set_sensitive(true);
        let expires_at = if grant["token_expires_at"].is_null() {
            None
        } else {
            Some(grant["token_expires_at"].as_f64()?)
        };
        let renewable = grant["token"]["refresh_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty());
        grant["token"] = Value::Null;
        let lease = Lease {
            connection,
            agent,
            service,
            saved,
            expires_at,
            invalidated: key.encrypt(&grant.to_string()),
        };
        (lease.live() || renewable).then_some((lease, header))
    };
    Ok(valid())
}
