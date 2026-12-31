//! Capabilities supplied by the server for validating and displaying agent settings.
use std::{collections::BTreeSet, sync::OnceLock};

use axum::http::HeaderMap;
use uuid::Uuid;

use crate::core::{http::{ApiError, AppState}, store::Invalidation};

use futures_util::future::BoxFuture;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};

use super::directory::DirectoryError;

type Read<'a, T> = BoxFuture<'a, Result<T, sqlx::Error>>;
type Options = fn(&mut PgConnection, i64, i64) -> Read<'_, (Value, i64)>;

type DriverCapabilities = for<'a, 'pool> fn(
    &'a mut Transaction<'pool, Postgres>,
    &'a str,
) -> BoxFuture<'a, Result<BTreeSet<&'static str>, DirectoryError>>;

type AssignEndpoint = for<'a, 'pool> fn(
    &'a mut Transaction<'pool, Postgres>,
    &'a AppState,
    i32,
    bool,
    i32,
    Uuid,
    &'a HeaderMap,
) -> BoxFuture<'a, Result<Vec<Invalidation>, ApiError>>;

#[async_trait::async_trait]
pub(crate) trait PortraitResource: Send + Sync {
    async fn lock_digest(
        &self, tx: &mut Transaction<'_, Postgres>, caller: i32, manager: i32,
    ) -> Result<String, DirectoryError>;

    async fn read_locked(
        &self, tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Vec<u8>, DirectoryError>;
}

pub(crate) struct DriverSettings {
    pub use_planner: bool,
}

pub(crate) struct Catalogue {
    pub driver_settings: fn(&str) -> Option<DriverSettings>,
    pub lock_profiles: for<'a> fn(&'a mut PgConnection, &'a [i32]) -> Read<'a, Vec<i32>>,
    pub lock_capability: for<'a> fn(&'a mut PgConnection, i32, &'a str) -> Read<'a, Option<i32>>,
    pub executor_label: fn(&mut PgConnection, Option<i32>) -> Read<'_, Option<(String, String)>>,
    pub profile_options: Options,
    pub speech_options: Options,
    pub endpoint_options: Options,
    pub driver_capabilities: DriverCapabilities,
    pub assign_endpoint: AssignEndpoint,
    /// Trusted projection of (id, label), joined in the same read snapshot.
    pub profile_labels: &'static str,
    pub portrait: fn(&str) -> Option<Box<dyn PortraitResource>>,
}

static CATALOGUE: OnceLock<Catalogue> = OnceLock::new();

pub(crate) fn bind(catalogue: Catalogue) {
    CATALOGUE.get_or_init(|| catalogue);
}

pub(super) fn catalogue() -> &'static Catalogue {
    CATALOGUE.get().expect("Agent configuration catalogue must be bound at server startup")
}
