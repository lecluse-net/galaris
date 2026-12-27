//! Small, non-secret runtime settings read outside a caller's transaction.
//! Only the server pool with a live invalidation listener participates.
use std::{collections::BTreeMap, sync::Mutex};

use sqlx::PgPool;

use crate::core::store::{self, Scope};

type Values = BTreeMap<String, Option<String>>;

// Only small settings with known writers. Profile selection and settings
// administration both invalidate params. Authoritative reads use *_in.
const KEYS: &[&str] = &[
    "BROWSER_CONTENT_MAX_CHARS",
    "BROWSER_HTML_MAX_BYTES",
    "BROWSER_MAX_SESSIONS",
    "BROWSER_SCREENSHOT_MAX_TILES",
    "BROWSER_SCREENSHOT_MAX_TOTAL_BYTES",
    "BROWSER_SCREENSHOT_TILE_HEIGHT",
    "BROWSER_SESSION_TTL_SECONDS",
    "BROWSER_VIEWPORT_HEIGHT",
    "BROWSER_VIEWPORT_WIDTH",
    "CONTACT_CAPTURE_ENABLED",
    "DEFAULT_LANGUAGE",
    "HTTP_RATE_LIMIT_PER_MINUTE",
    "LLM_CALL_TIMEOUT_MINUTES",
    "LOCALIZATION",
    "MEMORY_AUTOMATION_MAX_ATTEMPTS",
    "MEMORY_AUTOMATION_POLL_SECONDS",
    "MEMORY_RECALL_CANDIDATE_LIMIT",
    "MEMORY_RESOURCE_MAX_BYTES",
    "MESSENGER_ENABLED_CHANNELS",
    "PROCESS_REFRESH_STALENESS_SECONDS",
    "PROCESS_REFRESH_TIMEOUT_SECONDS",
    "PROCESS_START_TIMEOUT_SECONDS",
    "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES",
    "REMOTE_FINALIZATION_TIMEOUT_SECONDS",
    "llm_profile_id",
];
const MAX_BYTES: usize = 256;

#[derive(Default)]
struct Generation {
    values: Mutex<Values>,
    loading: tokio::sync::Mutex<()>,
}

static SETTINGS: Scope<Generation> = Scope::new(&["params"]);

pub(crate) fn invalidate(pool: &PgPool) {
    store::invalidate(pool, &["params"]);
}

impl Generation {
    fn get(&self, names: &[&str]) -> Option<Values> {
        let rows = self.values.lock().unwrap();
        names
            .iter()
            .map(|&name| Some((name.to_owned(), rows.get(name)?.clone())))
            .collect()
    }
}

pub(crate) async fn stored_values(pool: &PgPool, names: &[&str]) -> Result<Values, sqlx::Error> {
    if !names.iter().all(|name| KEYS.contains(name)) {
        return super::stored_values_in(pool, names).await;
    }
    while let Some(current) = SETTINGS.get(pool) {
        if let Some(rows) = current.get(names) {
            return Ok(rows);
        }
        // Coalesce cold reads. Hot readers never wait for the database.
        let _load = current.loading.lock().await;
        let fresh = || SETTINGS.is_current(&current);
        if !fresh() {
            continue;
        }
        if let Some(rows) = current.get(names) {
            return Ok(rows);
        }
        let rows = super::stored_values_in(pool, names).await?;
        if !fresh() {
            continue;
        }
        if rows
            .values()
            .flatten()
            .all(|value| value.len() <= MAX_BYTES)
        {
            current.values.lock().unwrap().extend(rows.clone());
        }
        return Ok(rows);
    }
    super::stored_values_in(pool, names).await
}

pub async fn stored_value(pool: &PgPool, name: &str) -> Result<Option<String>, sqlx::Error> {
    if !KEYS.contains(&name) {
        return super::stored_value_in(pool, name).await;
    }
    if let Some(current) = SETTINGS.get(pool)
        && let Some(value) = current.values.lock().unwrap().get(name)
    {
        return Ok(value.clone());
    }
    Ok(stored_values(pool, &[name]).await?.remove(name).flatten())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{store::wakeup, websocket::Wakeup};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn cached_keys_are_public_scalars() {
        for key in KEYS {
            let parameter = super::super::definitions::find_parameter(key).unwrap();
            assert!(!parameter.secret && parameter.privileges().is_some());
            assert!(parameter.prompt_default().is_none());
            assert!(
                parameter
                    .default
                    .as_ref()
                    .is_none_or(|v| v.len() <= MAX_BYTES)
            );
        }
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_params_coalesce_reads_and_bypass_disconnected_or_unrelated_pools()
    -> Result<(), Box<dyn std::error::Error>> {
        let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?;
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .before_acquire(move |_, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(true) })
            })
            .connect(&url)
            .await?;
        let writer = PgPool::connect(&url).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&writer)
                .await?,
            "rust_test"
        );
        let key = "PROCESS_REFRESH_STALENESS_SECONDS";
        let keys = [key, "PROCESS_REFRESH_TIMEOUT_SECONDS"];
        let original = super::super::stored_value_in(&writer, key).await?;
        let set = |value: Option<String>| {
            sqlx::query("UPDATE params SET value=$2 WHERE name=$1")
                .bind(key)
                .bind(value)
                .execute(&writer)
        };
        set(Some("42".into())).await?;
        let Wakeup::Observer(_, connected) = wakeup() else {
            unreachable!()
        };
        connected(&pool, true);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let results =
            futures_util::future::join_all((0..32).map(|_| stored_values(&pool, &keys))).await;
        for result in results {
            assert_eq!(result?[key].as_deref(), Some("42"));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        set(Some("43".into())).await?;
        let read = || super::super::stored_value(&pool, key);
        assert_eq!(read().await?.as_deref(), Some("42"));
        assert_eq!(
            super::super::stored_value(&writer, key).await?.as_deref(),
            Some("43")
        );
        invalidate(&pool);
        assert_eq!(read().await?.as_deref(), Some("43"));
        connected(&pool, false);
        set(Some("44".into())).await?;
        assert_eq!(read().await?.as_deref(), Some("44"));
        connected(&pool, true);
        assert_eq!(read().await?.as_deref(), Some("44"));
        // Oversized legacy values must never occupy the store.
        invalidate(&pool);
        set(Some("0".repeat(MAX_BYTES + 1))).await?;
        assert_eq!(read().await?.unwrap().len(), MAX_BYTES + 1);
        set(original.clone()).await?;
        assert_eq!(read().await?, original);
        connected(&pool, false);
        Ok(())
    }
}
