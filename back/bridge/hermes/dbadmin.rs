//! Preserve historical Hermes configuration before Atlas removes its Agent columns.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_action::{self, ActionSpec, NativeAction, Trigger, sql_diagnostic},
    native_data::{self, ReconcileContext},
};
use galaris_params::ParameterEncryption;
use serde::Deserialize;
use serde_json::{Value, json};

const GROUP: &str = "bridge.hermes";
const ACTION: &str = "bridge.hermes.retire_agent_columns";
const ENCRYPT_ENV: &str = "bridge.hermes.data_env_encryption";
const COLUMNS: &[&str] = &[
    "url", "api_key", "model", "use_galaris_llm", "api_port", "dashboard_enabled",
    "dashboard_port", "dashboard_username", "dashboard_password_hash", "config", "compose",
    "mcp_token", "data_env",
];
const PAGE_SIZE: i64 = 100;

struct LegacySource {
    projection: String,
    matching: String,
}

impl LegacySource {
    async fn read(
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<Option<Self>, String> {
        let columns: BTreeSet<String> = query_scalar(
            "SELECT attname::text FROM pg_catalog.pg_attribute
             WHERE attrelid = 'public.agents'::regclass AND attnum > 0 AND NOT attisdropped",
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "inspect historical Hermes columns", &error))?
        .into_iter()
        .collect();
        let mut projection = Vec::new();
        let mut matching = vec!["a.agent_driver = 'hermes'".into()];
        for field in COLUMNS {
            let column = format!("hermes_{field}");
            if !columns.contains(&column) {
                continue;
            }
            // Both the projection and predicate use only compile-time identifiers.
            projection.push(format!("'{field}', a.{column}"));
            matching.push(if *field == "use_galaris_llm" {
                format!("a.{column} IS FALSE")
            } else {
                format!("to_jsonb(a.{column}) NOT IN ('null', 'false', '0', '\"\"', '{{}}', '\"hermes-agent\"')")
            });
        }
        Ok((!projection.is_empty()).then(|| Self {
            projection: format!("jsonb_build_object({})::text", projection.join(", ")),
            matching: format!(
                "({}) AND NOT EXISTS (SELECT 1 FROM public.hermes_agent_configs h WHERE h.agent_id = a.id)",
                matching.join(" OR "),
            ),
        }))
    }
}

#[derive(Deserialize)]
struct LegacyConfig {
    url: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    use_galaris_llm: Option<bool>,
    api_port: Option<i32>,
    dashboard_enabled: Option<bool>,
    dashboard_port: Option<i32>,
    dashboard_username: Option<String>,
    dashboard_password_hash: Option<String>,
    config: Option<String>,
    compose: Option<String>,
    mcp_token: Option<String>,
    data_env: Option<Value>,
}

fn encryption() -> Result<ParameterEncryption, String> {
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .map_err(|_| "missing deployment encryption key for Hermes DbAdmin")?;
    ParameterEncryption::new(&master).map_err(|_| "invalid deployment encryption key for Hermes DbAdmin".into())
}

fn protect(value: Option<String>, key: &ParameterEncryption) -> Option<String> {
    value.map(|string| key.seal_legacy_credential(&string).unwrap_or(string))
}

fn python_empty(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(value) => value.is_empty(),
        Value::Number(value) => value.as_f64() == Some(0.0),
        Value::Array(values) => values.is_empty(),
        Value::Object(values) => values.is_empty(),
        _ => false,
    }
}

fn protect_env(value: &mut Value, key: &ParameterEncryption) -> Result<bool, String> {
    match value {
        Value::Object(entries) => {
            let mut changed = false;
            for entry in entries.values_mut() {
                if let Value::String(value) = entry {
                    if let Some(ciphertext) = key.seal_legacy_credential(value) {
                        *value = ciphertext;
                        changed = true;
                    }
                } else if !python_empty(entry) {
                    return Err("unsupported Hermes environment value type".into());
                }
            }
            Ok(changed)
        }
        other if python_empty(other) => Ok(false),
        _ => Err("unsupported Hermes environment map format".into()),
    }
}

struct RetireAgentColumns;

impl NativeAction for RetireAgentColumns {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: ACTION,
            phase: "after_expand",
            checksum: "preserve-bridge-config-before-agent-column-removal-v2",
            required: true,
            compatible_checksums: &["preserve-bridge-config-before-agent-column-removal"],
            requires_schema: &[
                "agents.agent_driver",
                "hermes_agent_configs.agent_id",
                "hermes_agent_configs.url",
                "hermes_agent_configs.api_key",
                "hermes_agent_configs.model",
                "hermes_agent_configs.use_galaris_llm",
                "hermes_agent_configs.api_port",
                "hermes_agent_configs.dashboard_enabled",
                "hermes_agent_configs.dashboard_port",
                "hermes_agent_configs.dashboard_username",
                "hermes_agent_configs.dashboard_password_hash",
                "hermes_agent_configs.config",
                "hermes_agent_configs.compose",
                "hermes_agent_configs.mcp_token",
                "hermes_agent_configs.data_env",
            ],
            when_any: &[Trigger::ColumnRemovedPrefix("agents.hermes_")],
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let Some(source) = LegacySource::read(tx, database).await? else { return Ok(true); };
        let sql = format!("SELECT NOT EXISTS (SELECT 1 FROM public.agents a WHERE {})", source.matching);
        query_scalar(&sql).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify historical Hermes transfer", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        let Some(source) = LegacySource::read(tx, database).await? else { return Ok(()); };
        let key = encryption()?;
        let sql = format!(
            "SELECT a.id, {} AS configuration FROM public.agents a
             WHERE ($1::integer IS NULL OR a.id > $1) AND {}
             ORDER BY a.id LIMIT $2 FOR UPDATE OF a",
            source.projection, source.matching,
        );
        let mut last_id = None::<i32>;
        loop {
            let rows = query(&sql).bind(last_id).bind(PAGE_SIZE).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read historical Hermes configurations", &error))?;
            if rows.is_empty() {
                return Ok(());
            }
            for row in rows {
                let decode = |e| sql_diagnostic(database, "decode historical Hermes configuration", &e);
                let agent_id: i32 = row.try_get("id").map_err(decode)?;
                let raw: String = row.try_get("configuration").map_err(decode)?;
                let mut config: LegacyConfig = serde_json::from_str(&raw)
                    .map_err(|_| format!("invalid historical Hermes configuration for agent {agent_id}"))?;
                let mut data_env = config.data_env.take().filter(|v| !python_empty(v)).unwrap_or_else(|| json!({}));
                protect_env(&mut data_env, &key).map_err(|error| format!("{error} for agent {agent_id}"))?;
                query(
                    "INSERT INTO public.hermes_agent_configs
                         (agent_id, url, api_key, model, use_galaris_llm, api_port, dashboard_enabled,
                          dashboard_port, dashboard_username, dashboard_password_hash, config, compose, mcp_token, data_env)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14::text::jsonb)
                     ON CONFLICT (agent_id) DO NOTHING",
                )
                .bind(agent_id)
                .bind(config.url)
                .bind(protect(config.api_key, &key))
                .bind(config.model.filter(|value| !value.is_empty()).unwrap_or_else(|| "hermes-agent".into()))
                .bind(config.use_galaris_llm.unwrap_or(true))
                .bind(config.api_port)
                .bind(config.dashboard_enabled.unwrap_or(false))
                .bind(config.dashboard_port)
                .bind(config.dashboard_username)
                .bind(protect(config.dashboard_password_hash, &key))
                .bind(config.config)
                .bind(config.compose)
                .bind(protect(config.mcp_token, &key))
                .bind(data_env.to_string())
                .execute(&mut **tx)
                .await
                .map_err(|e| sql_diagnostic(database, "insert historical Hermes configuration", &e))?;
                last_id = Some(agent_id);
            }
        }
    }
}

async fn encrypt_environment(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    transactional(database, async |tx| {
        let mut key = None;
        let mut last_id = None::<i32>;
        let mut updated = 0;
        loop {
            let rows = query(
                "SELECT agent_id, data_env::text FROM public.hermes_agent_configs
                 WHERE ($1::integer IS NULL OR agent_id > $1) AND data_env <> '{}'::jsonb
                 ORDER BY agent_id LIMIT $2 FOR UPDATE",
            ).bind(last_id).bind(PAGE_SIZE).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read Hermes environment maps", &error))?;
            if rows.is_empty() {
                return Ok(Counts::from_writes(0, updated));
            }
            if key.is_none() {
                key = Some(encryption()?);
            }
            let encryption = key.as_ref().expect("encryption initialized for this page");
            for row in rows {
                let decode = |e| sql_diagnostic(database, "decode Hermes environment map", &e);
                let id: i32 = row.try_get("agent_id").map_err(decode)?;
                let text: String = row.try_get("data_env").map_err(decode)?;
                let mut value = serde_json::from_str(&text)
                    .map_err(|_| format!("invalid Hermes environment map for agent {id}"))?;
                if protect_env(&mut value, encryption).map_err(|error| format!("{error} for agent {id}"))? {
                    query(
                        "UPDATE public.hermes_agent_configs SET data_env = $2::text::jsonb, updated_at = now()
                         WHERE agent_id = $1",
                    ).bind(id).bind(value.to_string()).execute(&mut **tx).await
                        .map_err(|e| sql_diagnostic(database, "seal historical Hermes environment map", &e))?;
                    updated += 1;
                }
                last_id = Some(id);
            }
        }
    }).await?;
    Ok(())
}

pub fn register_action(catalogue: &mut native_action::Catalogue) -> Result<(), String> {
    catalogue.register(GROUP, RetireAgentColumns)
}

pub fn register_data(catalogue: &mut native_data::Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(GROUP, ENCRYPT_ENV, &["core.params.declarations"], true, encrypt_environment)?;
    // Messenger contact projection only changes contact_memory_item_id. Scope
    // evidence comes from Tasks and the journal's room/connection columns.
    catalogue.register_reconciler(
        GROUP, "bridge.hermes.session_bindings", &[ENCRYPT_ENV, "app.services.mandatory.connections"],
        true, crate::session_convergence::reconcile,
    )
}
