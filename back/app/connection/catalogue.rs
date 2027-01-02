//! Service projections consumed by Connection. The server supplies the readers.
//! A configuration used for a write must be loaded on the caller's locked transaction.
use super::{diagnostics::Inventory, refresh::Document, runtime::ConnectionValues};
use crate::{
    app::{agent::directory::DirectoryError, tools::Tool},
    core::{crypto::Encryption, events::Reply, http::{ApiError, AppState}},
};
use serde::Serialize;
use serde_json::Value;
use sqlx::{Error, PgConnection, PgPool, Postgres, Transaction, postgres::PgRow};
use std::{collections::{BTreeMap, HashMap}, sync::{Arc, OnceLock}};

/// Minimum protocol inputs for computing a connection's normalized schema.
/// Global values and presentation fields are separate, explicit selections.
pub const CONNECTION_COLUMNS: &str =
    "code, connection_schema, mcp_config, rest_config, file_share_config,
     messenger_config, mail_config, calendar_config, carddav_config, listener_config";

#[derive(sqlx::FromRow)]
pub struct PolicyService {
    pub code: String,
    pub calendar: bool,
    pub mail: bool,
    pub external: bool,
    pub can_disable: bool,
    pub conversation_tools: Value,
}

pub struct ConnectionConfiguration {
    pub code: String,
    pub can_disable: bool,
    pub schema: Value,
    pub globals: Value,
    pub calendar: Value,
    pub mail: Value,
    /// Mail shares the Service URI namespace with a separate file provider.
    pub multiple: bool,
}

pub struct ConnectionOptions(pub Arc<serde_json::value::RawValue>);

impl Serialize for ConnectionOptions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

pub struct CalendarSettings {
    pub settings: BTreeMap<&'static str, String>,
    pub mapped: Vec<&'static str>,
    pub values: BTreeMap<&'static str, String>,
}

impl CalendarSettings {
    pub(super) fn setting(&self, name: &str) -> Option<&str> {
        self.settings.get(name).map(String::as_str)
    }

    pub(super) fn maps(&self, role: &str) -> bool {
        self.mapped.contains(&role)
    }
}

type Read<'a, T> = Reply<'a, Result<T, Error>>;
type ById<T> = for<'a> fn(&'a mut PgConnection, i32) -> Read<'a, Option<T>>;

pub struct Catalogue {
    pub read_privileges: &'static [&'static str],
    pub options: for<'a> fn(&'a PgPool, bool) -> Read<'a, ConnectionOptions>,
    pub lock_by_code: for<'a> fn(&'a mut PgConnection, &'a str) -> Read<'a, Option<i32>>,
    pub lock_mutability: ById<bool>,
    pub configuration: ById<ConnectionConfiguration>,
    pub lock_configuration: ById<ConnectionConfiguration>,
    pub policy: ById<PolicyService>,
    pub editable: fn(&str, bool) -> bool,
    pub sealed: fn(&str) -> bool,
    pub schema: fn(&PgRow) -> Result<Value, Error>,
    pub from_row: fn(&PgRow) -> Result<ConnectionConfiguration, Error>,
    pub mail: fn(&PgRow, bool) -> Result<(ConnectionConfiguration, Option<Value>), Error>,
    pub password_fields: for<'a> fn(&'a mut PgConnection, &'a [i32]) -> Read<'a, BTreeMap<i32, Vec<String>>>,
    pub messenger: for<'a> fn(&'a mut PgConnection, &'a [i32]) -> Read<'a, HashMap<i32, (Value, ConnectionConfiguration)>>,
    pub calendar: for<'a> fn(
        &'a mut PgConnection, i32, Option<i32>, Option<i32>, &'a Encryption,
    ) -> Reply<'a, Option<CalendarSettings>>,
    pub inventory: for<'a> fn(
        &'a mut PgConnection, &'a Encryption, i32, Option<(i32, i32)>, &'a ConnectionValues, &'a Value,
    ) -> Read<'a, Option<Inventory>>,
    pub internal: fn(&str) -> bool,
    pub directory_read: fn(&str) -> bool,
    pub human_only: &'static [&'static str],
    pub tool: fn(&str, bool, &Value) -> Option<&'static Tool>,
    pub details: for<'a, 'tx> fn(
        &'a mut Transaction<'tx, Postgres>, i32, &'a str, i32,
    ) -> Reply<'a, Result<Value, DirectoryError>>,
    pub initialize: for<'a> fn(&'a mut PgConnection, &'a [i32]) -> Reply<'a, Result<(), ApiError>>,
    pub search: for<'a> fn(&'a AppState, i32, &'a str) -> Reply<'a, Result<(Vec<Document>, usize), ApiError>>,
}

/// Keep the same configured model for every batch of one index refresh.
pub trait EmbeddingModel: Send + Sync {
    fn key(&self) -> String;
    fn code(&self) -> &str;
    fn embed<'a>(
        &'a self, key: Option<&'a Encryption>, texts: Vec<String>,
    ) -> Reply<'a, Result<Vec<Vec<f32>>, ()>>;
}

pub struct Sources {
    pub services: Catalogue,
    pub configured_tools: fn(&str, bool, bool) -> Vec<&'static Tool>,
    pub embedding: for<'a> fn(&'a mut PgConnection) -> Read<'a, Option<Box<dyn EmbeddingModel>>>,
    pub calendar_endpoint: fn(&str) -> Option<url::Url>,
    pub calendar_exchange: for<'a> fn(
        &'a url::Url, &'a url::Url, &'a str,
    ) -> Reply<'a, Result<(axum::http::StatusCode, Vec<u8>), ApiError>>,
    pub shared_files: &'static [&'static str],
    pub file_protocols: &'static [&'static str],
    pub room_aliases: &'static [&'static str],
    pub room_protocol: Option<&'static str>,
}

pub static SOURCES: OnceLock<Sources> = OnceLock::new();

pub(super) fn sources() -> &'static Sources {
    #[cfg(all(test, galaris_server))]
    crate::bind_connection_sources();
    SOURCES.get().expect("connection sources bound at startup")
}

pub(super) fn catalogue() -> &'static Catalogue {
    &sources().services
}
