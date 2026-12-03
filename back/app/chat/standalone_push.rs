//! Browser subscription persistence, not notification dispatch.

use std::fmt::Write as _;

use galaris_database::{Error, Postgres, Transaction, query, query_scalar};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use url::Url;

const ENDPOINT_ERROR: &str = "A Web Push endpoint must be an HTTPS URL without credentials.";
const MAX_ENDPOINT: usize = 4096;
const MAX_KEY: usize = 512;
// Python's legacy timestamp conversion uses datetime with a maximum year of 9999.
const MAX_EXPIRATION_MS: f64 = 253_402_300_800_000.0;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    endpoint: String,
    expiration_time: Option<f64>,
    keys: Keys,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    endpoint: String,
}

#[derive(Serialize)]
pub struct Receipt {
    id: String,
    enabled: bool,
}

pub struct Subscription {
    endpoint: Endpoint,
    expiration_time: Option<f64>,
    keys: Keys,
}

pub struct Endpoint(String);

impl Endpoint {
    fn parse(raw: String) -> Result<Self, &'static str> {
        if raw.is_empty() || raw.chars().count() > MAX_ENDPOINT {
            return Err("Web Push endpoint length is invalid.");
        }
        let endpoint = raw.trim();
        let authority = endpoint
            .get(..8)
            .filter(|prefix| prefix.eq_ignore_ascii_case("https://"))
            .and_then(|_| endpoint[8..].split(['/', '?', '#']).next())
            .filter(|authority| !authority.is_empty() && !authority.contains(['@', '\\']));
        if authority.is_none()
            || endpoint.chars().any(char::is_control)
            || !Url::parse(endpoint).is_ok_and(|url| url.has_host())
        {
            return Err(ENDPOINT_ERROR);
        }
        // Parsing is validation only. The original, trimmed browser capability
        // is the delivery address and the established database identity.
        Ok(Self(endpoint.to_owned()))
    }

    fn hash(&self) -> String {
        let mut hash = String::with_capacity(64);
        for byte in digest(&SHA256, self.0.as_bytes()).as_ref() {
            write!(hash, "{byte:02x}").expect("writing to a String");
        }
        hash
    }
}

impl Create {
    pub fn validated(self) -> Result<Subscription, &'static str> {
        if [&self.keys.p256dh, &self.keys.auth]
            .into_iter()
            .any(|key| key.is_empty() || key.chars().count() > MAX_KEY)
        {
            return Err("Web Push subscription key length is invalid.");
        }
        if self
            .expiration_time
            .is_some_and(|value| !(0.0..MAX_EXPIRATION_MS).contains(&value))
        {
            return Err("Web Push expiration time is invalid.");
        }
        Ok(Subscription {
            endpoint: Endpoint::parse(self.endpoint)?,
            expiration_time: self.expiration_time,
            keys: self.keys,
        })
    }
}

impl Delete {
    pub fn validated(self) -> Result<Endpoint, &'static str> {
        Endpoint::parse(self.endpoint)
    }
}

pub async fn subscribe(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    subscription: Subscription,
    seal: impl Fn(&str) -> String,
) -> Result<Receipt, Error> {
    let id: String = query_scalar(
        "INSERT INTO public.chat_push_subscriptions
            (id, user_id, endpoint_hash, endpoint_encrypted, p256dh_encrypted, auth_encrypted, expiration_time)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, to_timestamp($6::double precision / 1000))
         ON CONFLICT (endpoint_hash) DO UPDATE SET
            user_id=excluded.user_id, endpoint_encrypted=excluded.endpoint_encrypted,
            p256dh_encrypted=excluded.p256dh_encrypted, auth_encrypted=excluded.auth_encrypted,
            expiration_time=excluded.expiration_time, enabled=true, failure_count=0,
            last_failure_at=NULL, updated_at=now()
         RETURNING id::text",
    )
    .bind(user)
    .bind(subscription.endpoint.hash())
    .bind(seal(&subscription.endpoint.0))
    .bind(seal(&subscription.keys.p256dh))
    .bind(seal(&subscription.keys.auth))
    .bind(subscription.expiration_time)
    .fetch_one(&mut **tx)
    .await?;
    // Reusing a browser endpoint under another signed-in account does not
    // transfer any of the previous account's undelivered notifications.
    query(
        "UPDATE public.chat_push_deliveries SET status='cancelled', locked_at=NULL
         WHERE subscription_id=$1::text::uuid AND user_id<>$2 AND status IN ('pending', 'sending')",
    )
    .bind(&id)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    Ok(Receipt { id, enabled: true })
}

pub async fn unsubscribe(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    endpoint: Endpoint,
) -> Result<(), Error> {
    query(
        "UPDATE public.chat_push_subscriptions SET enabled=false, updated_at=now()
         WHERE user_id=$1 AND endpoint_hash=$2",
    )
    .bind(user)
    .bind(endpoint.hash())
    .execute(&mut **tx)
    .await?;
    Ok(())
}
