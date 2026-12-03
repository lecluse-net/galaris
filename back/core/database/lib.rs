//! PostgreSQL connections for native infrastructure operations.

use serde::Deserialize;
use sqlx::ConnectOptions;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use std::{fmt::Write, time::Duration};
use url::Url;

pub use sqlx::postgres::{PgConnection, PgDatabaseError, PgErrorPosition, PgPool, PgRow};
pub use sqlx::{
    Acquire, Connection, Error, Postgres, Row, Transaction, query, query_scalar, raw_sql,
};

pub mod notifications;
mod pool_lifecycle;

pub use pool_lifecycle::PoolLifecycle;

/// PostgreSQL rejects NUL even when escaped in a JSONB key or string value.
pub fn sanitize_jsonb(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(value) => value.retain(|character| character != '\0'),
        Value::Array(values) => values.iter_mut().for_each(sanitize_jsonb),
        Value::Object(object) => {
            if object.keys().any(|key| key.contains('\0')) {
                for (mut key, value) in std::mem::take(object) {
                    key.retain(|character| character != '\0');
                    object.insert(key, value);
                }
            }
            object.values_mut().for_each(sanitize_jsonb);
        }
        _ => {}
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    host: String,
    port: u16,
    database: String,
    user: String,
    password: String,
    statement_timeout_ms: u32,
    lock_timeout_ms: u32,
}

impl Settings {
    pub fn new(
        host: String,
        port: u16,
        database: String,
        user: String,
        password: String,
        statement_timeout_ms: u32,
        lock_timeout_ms: u32,
    ) -> Self {
        Self {
            host,
            port,
            database,
            user,
            password,
            statement_timeout_ms,
            lock_timeout_ms,
        }
    }

    /// Connection settings shared by the packaged Rust server and DbAdmin.
    /// Report invalid variable names without including their contents.
    pub fn from_environment() -> Result<Self, String> {
        fn value(name: &str, default: &str) -> Result<String, String> {
            match std::env::var(name) {
                Ok(value) if !value.is_empty() => Ok(value),
                Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
                _ => Err(format!("{name} must be a non-empty UTF-8 setting")),
            }
        }
        fn number<T: std::str::FromStr + PartialOrd>(name: &str, default: &str, min: T) -> Result<T, String> {
            value(name, default)?.parse::<T>().ok().filter(|number| *number >= min)
                .ok_or_else(|| format!("{name} has an invalid value"))
        }

        Ok(Self::new(
            value("POSTGRES_HOST", "postgres")?,
            number("POSTGRES_PORT", "5432", 1)?,
            value("POSTGRES_DB", "galaris")?,
            value("POSTGRES_USER", "galaris")?,
            value("POSTGRES_PASSWORD", "app_secret")?,
            number("DB_STATEMENT_TIMEOUT_MS", "120000", 1_000)?,
            number("DB_LOCK_TIMEOUT_MS", "10000", 100)?,
        ))
    }

    /// Connection URL for schema-scoped PostgreSQL tools. Never log the URL.
    pub fn schema_url(&self, schema: &str, statement_timeout_ms: u32) -> Result<String, String> {
        // Retain the embedded Atlas default when no policy is configured,
        // but never override an operator's explicit requirement for TLS.
        let mode = configured_ssl_mode()?.unwrap_or(PgSslMode::Disable);
        self.schema_url_for_mode(schema, statement_timeout_ms, mode)
    }

    fn schema_url_for_mode(
        &self, schema: &str, statement_timeout_ms: u32, mode: PgSslMode,
    ) -> Result<String, String> {
        let invalid = |_| "invalid PostgreSQL connection URL".to_owned();
        let mut url = Url::parse("postgresql://localhost").map_err(|_| invalid(()))?;
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        url.set_host(Some(&host)).map_err(|_| invalid(()))?;
        url.set_port(Some(self.port)).map_err(invalid)?;
        url.set_username(&percent_encoded(&self.user)).map_err(invalid)?;
        url.set_password(Some(&percent_encoded(&self.password))).map_err(invalid)?;
        url.path_segments_mut().map_err(invalid)?.clear().push(&self.database);
        url.query_pairs_mut()
            .append_pair("sslmode", ssl_mode_name(mode))
            .append_pair("search_path", schema)
            .append_pair("connect_timeout", "10")
            .append_pair("options", &format!("-c statement_timeout={statement_timeout_ms} -c lock_timeout={}", self.lock_timeout_ms));
        Ok(url.into())
    }

    pub fn scrub_secrets(&self, message: &str) -> String {
        self.scrub_secrets_and(message, &[])
    }

    /// Also redact values supplied by the owning operation. Prefer a complete
    /// match when an additional value is part of a PostgreSQL credential.
    pub fn scrub_secrets_and(&self, message: &str, additional: &[String]) -> String {
        let mut result = message.replace('\0', "");
        let encoded = percent_encoded(&self.password);
        let form = encoded.replace("%20", "+");
        let mut variants: Vec<_> = [self.password.as_str(), encoded.as_str(), form.as_str()].into_iter()
            .chain(additional.iter().map(String::as_str))
            .filter(|value| !value.is_empty()).collect();
        variants.sort_unstable_by_key(|variant| std::cmp::Reverse(variant.len()));
        for variant in variants {
            result = result.replace(variant, "***");
        }
        result
    }

    pub async fn connect_read_only(&self, application_name: &str) -> Result<PgConnection, String> {
        self.connect(true, application_name).await
    }

    pub async fn connect_for_write(&self, application_name: &str) -> Result<PgConnection, String> {
        self.connect(false, application_name).await
    }

    /// Reserve a bounded, lazy pool with read-only sessions in the current Tokio runtime.
    pub fn read_only_pool(
        &self,
        application_name: &str,
        max_connections: u32,
        acquire_timeout: Duration,
    ) -> Result<PgPool, String> {
        self.pool(true, application_name, max_connections, acquire_timeout)
    }

    /// Reserve a bounded, lazy pool for native write transaction owners.
    pub fn write_pool(
        &self,
        application_name: &str,
        max_connections: u32,
        acquire_timeout: Duration,
    ) -> Result<PgPool, String> {
        self.pool(false, application_name, max_connections, acquire_timeout)
    }

    /// Application pools retain their read/write separation and honor the
    /// operator's existing checkout and recycling settings.
    pub fn traffic_pools(
        &self,
        read_limit: u32,
        write_limit: u32,
        lifecycle: &PoolLifecycle,
    ) -> Result<(PgPool, PgPool), String> {
        if read_limit == 0 || write_limit == 0 {
            return Err("invalid PostgreSQL pool limits".to_owned());
        }
        let reader = self.connect_options(true, "galaris-http-read")?;
        let writer = self.connect_options(false, "galaris-http-write")?;
        Ok((lifecycle.options(read_limit).connect_lazy_with(reader),
            lifecycle.options(write_limit).connect_lazy_with(writer)))
    }

    fn pool(
        &self,
        read_only: bool,
        application_name: &str,
        max_connections: u32,
        acquire_timeout: Duration,
    ) -> Result<PgPool, String> {
        if max_connections == 0 || acquire_timeout.is_zero() {
            return Err("invalid PostgreSQL pool limits".to_owned());
        }
        let options = self.connect_options(read_only, application_name)?;
        Ok(PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(acquire_timeout)
            .connect_lazy_with(options))
    }

    async fn connect(
        &self,
        read_only: bool,
        application_name: &str,
    ) -> Result<PgConnection, String> {
        let options = self.connect_options(read_only, application_name)?;
        tokio::time::timeout(Duration::from_secs(10), options.connect())
            .await
            .map_err(|_| "PostgreSQL connection deadline elapsed".to_owned())?
            .map_err(|error| self.diagnostic(&error))
    }

    fn connect_options(&self, read_only: bool, application_name: &str) -> Result<PgConnectOptions, String> {
        let statement_timeout = self.statement_timeout_ms.to_string();
        let lock_timeout = self.lock_timeout_ms.to_string();
        let ssl_mode = configured_ssl_mode()?.unwrap_or_default();
        let mut server_settings = vec![
            ("statement_timeout", statement_timeout.as_str()),
            ("lock_timeout", lock_timeout.as_str()),
        ];
        if read_only {
            server_settings.push(("default_transaction_read_only", "on"));
        }
        Ok(PgConnectOptions::new_without_pgpass()
            .host(&self.host)
            .port(self.port)
            .database(&self.database)
            .username(&self.user)
            .password(&self.password)
            .ssl_mode(ssl_mode)
            .application_name(application_name)
            .options(server_settings))
    }

    pub fn diagnostic(&self, error: &sqlx::Error) -> String {
        self.scrub_secrets(&error.to_string()).chars().take(4000).collect()
    }
}

fn configured_ssl_mode() -> Result<Option<PgSslMode>, String> {
    match std::env::var("PGSSLMODE") {
        Ok(value) => value.parse().map(Some).map_err(|_| "invalid PGSSLMODE".to_owned()),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err("invalid PGSSLMODE".to_owned()),
    }
}

fn ssl_mode_name(mode: PgSslMode) -> &'static str {
    match mode {
        PgSslMode::Disable => "disable",
        PgSslMode::Allow => "allow",
        PgSslMode::Prefer => "prefer",
        PgSslMode::Require => "require",
        PgSslMode::VerifyCa => "verify-ca",
        PgSslMode::VerifyFull => "verify-full",
    }
}

fn percent_encoded(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => encoded.push(char::from(byte)),
            _ => { let _ = write!(encoded, "%{byte:02X}"); }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_credentials_are_escaped_once_and_redacted_in_supported_forms() {
        let database = Settings {
            host: "127.0.0.1".into(), database: "synthetic".into(), port: 5432,
            user: "test user".into(), password: "synthetic@%+/ value".into(),
            statement_timeout_ms: 20_000, lock_timeout_ms: 8_000,
        };
        let url = database.schema_url("public", 80_000).unwrap();
        assert!(url.contains("test%20user:synthetic%40%25%2B%2F%20value@"));
        let message = format!("cannot add column: {url} {} synthetic%40%25%2B%2F%20value synthetic%40%25%2B%2F+value", database.password);
        let redacted = database.scrub_secrets(&message);
        assert!(redacted.contains("cannot add column") && redacted.contains("search_path=public"));
        assert!(!redacted.contains("synthetic%40") && !redacted.contains(&database.password));
    }

    #[test]
    fn atlas_schema_urls_keep_the_explicit_postgres_tls_policy() {
        let database = Settings::new("pg-test".into(), 5432, "synthetic".into(), "test user".into(),
            "test password".into(), 20_000, 8_000);
        for expected in ["disable", "allow", "prefer", "require", "verify-ca", "verify-full"] {
            let mode = expected.to_ascii_uppercase().parse().unwrap();
            let url = Url::parse(&database.schema_url_for_mode("reference", 80_000, mode).unwrap()).unwrap();
            assert_eq!(url.query_pairs().find(|(name, _)| name == "sslmode").unwrap().1, expected);
            assert_eq!(url.query_pairs().find(|(name, _)| name == "search_path").unwrap().1, "reference");
        }
    }
}
