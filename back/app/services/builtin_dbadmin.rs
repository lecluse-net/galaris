//! Reconcile the built-in Service identities, their historical names and defaults.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{Counts, Dataset, reconcile, transactional},
    native_data::Catalogue,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

const GROUP: &str = "app.services.builtin";
const LEGACY_CONNECTIONS: &str = "app.services.legacy_default_connections";
const LEGACY_CALENDAR: &str = "app.services.legacy_calendar_provider";
const LEGACY_NAMES: &str = "app.services.builtin_names";
const MANDATORY: &str = "app.services.mandatory.services";
const MANDATORY_CONNECTIONS: &str = "app.services.mandatory.connections";
const PARAMETER_INDEXING: &str = "services.fileindexing";
const JSON_OPTIONAL_FIELDS: &[&str] = &["mcp_config", "file_share_config", "listener_config", "task_config"];
const SERVICE_COLUMNS: &[&str] = &["label", "description", "capabilities", "can_disable", "mcp_config",
    "file_share_config", "messenger_config", "listener_config", "connection_schema", "global_params", "task_config"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltinSeed {
    connections: BTreeMap<String, ConnectionPolicy>,
    legacy_names: Vec<(String, String, String)>,
    services: Vec<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionPolicy {
    default_active: bool,
    mandatory: bool,
}

fn seed() -> Result<BuiltinSeed, String> {
    serde_json::from_str(include_str!("builtin_seed.json"))
        .map_err(|error| format!("invalid bundled Service dataset: {error}"))
}

fn error(database: &Settings, stage: &str, cause: Error) -> String {
    format!("{stage}: {}", database.diagnostic(&cause))
}

fn dataset(key: &str, columns: &[&str], rows: Vec<Map<String, Value>>) -> Dataset {
    Dataset {
        table: "services".into(),
        natural_key: vec![key.into()],
        rows,
        update_columns: Some(columns.iter().map(|column| (*column).into()).collect()),
        update_only_null: false,
        delete_missing: false,
    }
}

async fn lock_services(database: &Settings, tx: &mut Transaction<'_, Postgres>) -> Result<(), String> {
    query("LOCK TABLE public.services IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx).await
        .map_err(|cause| error(database, "lock built-in Service identities", cause))?;
    Ok(())
}

async fn legacy_default_connections(database: &Settings) -> Result<Counts, String> {
    transactional(database, async |tx| {
        let changed = query(
            "UPDATE public.connections AS c
             SET active = true
             FROM public.services AS service, public.agents AS agent
             WHERE c.service_id = service.id AND c.agent_id = agent.id
               AND service.code IN ('process_admin', 'goal_management', 'agent_admin', 'service_admin')
               AND NOT c.active AND agent.deleted_at IS NULL
               AND NOT EXISTS (
                 SELECT 1 FROM public.connection_params AS scope
                 WHERE scope.connection_id = c.id
                   AND scope.param_name = 'services.management_scope'
                   AND scope.param_value IS NOT NULL
               )",
        ).execute(&mut **tx).await
            .map_err(|cause| error(database, "activate legacy default Service connections", cause))?
            .rows_affected();
        Ok(Counts::from_writes(0, i64::try_from(changed).map_err(|_| "too many legacy connections")?))
    }).await
}

async fn legacy_calendar_provider(database: &Settings) -> Result<Counts, String> {
    reconcile(database, async |tx| {
        lock_services(database, tx).await?;
        let old_id: Option<i32> = query_scalar(
            "SELECT id FROM public.services WHERE code = 'calendar' AND can_disable",
        ).fetch_optional(&mut **tx).await
            .map_err(|cause| error(database, "locate the historical external Calendar Service", cause))?;
        let mut rows = Vec::new();
        if let Some(id) = old_id {
            let used: BTreeSet<String> = query_scalar(
                "SELECT code FROM public.services WHERE code LIKE 'calendar-provider%'",
            ).fetch_all(&mut **tx).await
                .map_err(|cause| error(database, "inspect Calendar provider identities", cause))?
                .into_iter().collect();
            let mut code = "calendar-provider".to_owned();
            for suffix in 2.. {
                if !used.contains(&code) {
                    break;
                }
                code = format!("calendar-provider-{suffix}");
            }
            rows.push(Map::from_iter([("id".into(), id.into()), ("code".into(), code.into())]));
        }
        Ok(dataset("id", &["code"], rows))
    }).await
}

async fn builtin_names(database: &Settings) -> Result<Counts, String> {
    let names = seed()?.legacy_names;
    reconcile(database, async |tx| {
        lock_services(database, tx).await?;
        let codes: Vec<&str> = names.iter().flat_map(|(old, new, _)| [old.as_str(), new.as_str()]).collect();
        let records = query("SELECT id, code FROM public.services WHERE code = ANY($1)")
            .bind(codes).fetch_all(&mut **tx).await
            .map_err(|cause| error(database, "read existing built-in Service names", cause))?;
        let existing: BTreeMap<String, i32> = records.iter().map(|record| {
            Ok((record.try_get("code")?, record.try_get("id")?))
        }).collect::<Result<_, Error>>()
            .map_err(|cause| error(database, "decode existing built-in Service names", cause))?;
        let mut rows = Vec::new();
        for (old, code, label) in names {
            let Some(id) = existing.get(&old) else { continue };
            if existing.contains_key(&code) {
                return Err(format!("Cannot rename the {old} Service: {code} already exists"));
            }
            rows.push(Map::from_iter([
                ("id".into(), (*id).into()), ("code".into(), code.into()), ("label".into(), label.into()),
            ]));
        }
        Ok(dataset("id", &["code", "label"], rows))
    }).await
}

struct Existing {
    can_disable: bool,
    file_indexing_mode: String,
    mail_only: bool,
    global_params: Option<Value>,
    absent_config: BTreeSet<&'static str>,
}

async fn required_services(database: &Settings) -> Result<Counts, String> {
    let rows = seed()?.services;
    reconcile(database, async |tx| {
        lock_services(database, tx).await?;
        let codes = rows.iter().map(|row| row.get("code").and_then(Value::as_str)
            .ok_or("missing bundled Service code")).collect::<Result<Vec<_>, _>>()?;
        let records = query(
            "SELECT code, can_disable, file_indexing_mode, global_params,
                    NULLIF(mail_config, 'null'::jsonb) IS NOT NULL
                        AND (NULLIF(file_share_config, 'null'::jsonb) IS NULL
                            OR file_share_config = '{}'::jsonb OR file_share_config->>'service' = 'mail') AS mail_only,
                    mcp_config, file_share_config, listener_config, task_config
             FROM public.services WHERE code = ANY($1)",
        ).bind(codes).fetch_all(&mut **tx).await
            .map_err(|cause| error(database, "read existing built-in Service configuration", cause))?;
        let existing: BTreeMap<String, Existing> = records.iter().map(|record| {
            let mut absent_config = BTreeSet::new();
            for field in JSON_OPTIONAL_FIELDS {
                if record.try_get::<Option<Value>, _>(*field)?.is_none_or(|value| value.is_null()) {
                    absent_config.insert(*field);
                }
            }
            Ok((record.try_get("code")?, Existing {
                can_disable: record.try_get("can_disable")?,
                file_indexing_mode: record.try_get("file_indexing_mode")?,
                mail_only: record.try_get::<Option<bool>, _>("mail_only")?.unwrap_or(false),
                global_params: record.try_get("global_params")?,
                absent_config,
            }))
        }).collect::<Result<_, Error>>()
            .map_err(|cause| error(database, "decode existing built-in Service configuration", cause))?;
        let rows = rows.into_iter().map(|mut row| {
            // Absence means not owned. In particular retain the administrator's
            // existing Messenger binding when no built-in binding is declared.
            if row.get("messenger_config").is_some_and(Value::is_null) {
                row.remove("messenger_config");
            }
            let code = row.get("code").and_then(Value::as_str).ok_or("missing bundled Service code")?;
            if let Some(record) = existing.get(code) {
                if matches!(code, "contact" | "task") && record.can_disable {
                    return Err(format!("Cannot install the mandatory {code} Service over an existing custom Service"));
                }
                preserve_admin_defaults(code == "browser", record, &mut row)?;
            }
            Ok(row)
        }).collect::<Result<_, String>>()?;
        Ok(dataset("code", SERVICE_COLUMNS, rows))
    }).await
}

fn preserve_admin_defaults(browser: bool, record: &Existing, row: &mut Map<String, Value>) -> Result<(), String> {
    let browser_default = browser.then(|| {
        row["connection_schema"]["params"]["public_access_mode"]["default"].clone()
    });
    let defaults = row.get_mut("global_params").and_then(Value::as_object_mut)
        .ok_or("invalid bundled Service defaults")?;
    if let Some(default) = browser_default {
        // Fresh installs use the more permissive default separately supplied
        // by the seed. An installed Service still inherits its schema default.
        defaults.insert("public_access_mode".into(), json!({"value":default, "forced":false}));
    }
    if !record.mail_only && defaults.contains_key(PARAMETER_INDEXING) {
        let legacy = record.file_indexing_mode.as_str();
        defaults.insert(PARAMETER_INDEXING.into(), json!({
            "value": if legacy.is_empty() { "excluded" } else { legacy }, "forced": false,
        }));
    }
    if let Some(old) = record.global_params.as_ref().and_then(Value::as_object) {
        defaults.extend(old.clone());
    }
    for field in &record.absent_config {
        // Both database NULL and JSON null read as None through the old ORM.
        // Do not write an otherwise converged row just to change that encoding.
        if row.get(*field).is_some_and(Value::is_null) {
            row.remove(*field);
        }
    }
    Ok(())
}

async fn required_connections(database: &Settings) -> Result<Counts, String> {
    let policy = seed()?.connections;
    let codes: Vec<&str> = policy.keys().map(String::as_str).collect();
    let default_active: Vec<bool> = policy.values().map(|value| value.default_active).collect();
    let mandatory: Vec<bool> = policy.values().map(|value| value.mandatory).collect();
    transactional(database, async |tx| {
        // The natural key deliberately ignores account slots, as the legacy
        // dataset does. Serialize with writers of either kind of slot.
        query("LOCK TABLE public.connections IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut **tx).await
            .map_err(|cause| error(database, "lock built-in Service connections", cause))?;
        let receipt = query(
            "WITH desired_services AS MATERIALIZED (
                SELECT s.id, p.default_active,
                       p.mandatory AND (s.code <> 'chat' OR NOT EXISTS (
                           SELECT 1 FROM public.services WHERE code = 'conversation'
                       )) AS enforce_activation
                FROM public.services s
                JOIN unnest($1::text[], $2::bool[], $3::bool[]) p(code, default_active, mandatory)
                  ON p.code = s.code
             ), live_agents AS MATERIALIZED (
                SELECT id FROM public.agents WHERE deleted_at IS NULL
             ), ambiguous AS MATERIALIZED (
                SELECT 1 FROM public.connections c
                JOIN desired_services s ON c.service_id = s.id AND s.enforce_activation
                JOIN live_agents a ON c.agent_id = a.id
                GROUP BY c.service_id, c.agent_id HAVING count(*) > 1
                LIMIT 1
             ), activated AS (
                UPDATE public.connections c SET active = true
                FROM desired_services s, live_agents a
                WHERE c.service_id = s.id AND c.agent_id = a.id
                  AND s.enforce_activation AND NOT c.active AND NOT EXISTS (SELECT 1 FROM ambiguous)
                RETURNING c.id
             ), installed AS (
                INSERT INTO public.connections (service_id, agent_id, active)
                SELECT s.id, a.id, s.default_active FROM desired_services s CROSS JOIN live_agents a
                WHERE NOT EXISTS (SELECT 1 FROM ambiguous) AND NOT EXISTS (
                    SELECT 1 FROM public.connections c WHERE c.service_id = s.id AND c.agent_id = a.id
                )
                RETURNING id
             )
             SELECT EXISTS (SELECT 1 FROM ambiguous) AS ambiguous,
                    (SELECT count(*) FROM installed) AS inserted,
                    (SELECT count(*) FROM activated) AS updated",
        ).bind(codes).bind(default_active).bind(mandatory).fetch_one(&mut **tx).await
            .map_err(|cause| error(database, "install built-in Service connections", cause))?;
        let read = |cause| error(database, "decode built-in Service connection counts", cause);
        if receipt.try_get::<bool, _>("ambiguous").map_err(read)? {
            // Confirm the intended single activation target before changing
            // anything. The old map picked an unspecified existing account.
            return Err("Cannot activate a mandatory Service with multiple connections for one agent".into());
        }
        let inserted = receipt.try_get::<i64, _>("inserted").map_err(read)?;
        let updated = receipt.try_get("updated").map_err(read)?;
        Ok(Counts::from_writes(u64::try_from(inserted).map_err(|_| "invalid inserted connection count")?, updated))
    }).await
}

/// Seed the ordinary integrated connections for a newly inserted Agent in the
/// caller's write transaction. Never inherit the installation assistant's
/// grants, provision a credential, or re-enable an existing connection.
pub async fn seed_new_agent_connections(
    connection: &mut PgConnection,
    agent: i32,
) -> Result<(), Error> {
    let policy = seed().map_err(Error::Protocol)?.connections;
    let codes: Vec<&str> = policy.keys().map(String::as_str).collect();
    let active: Vec<bool> = policy.values().map(|value| value.default_active).collect();
    // As with the historical dataset, the natural key ignores account slots.
    query("LOCK TABLE public.connections IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *connection).await?;
    query(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT service.id, agent.id, policy.active
         FROM public.agents agent CROSS JOIN public.services service
         JOIN unnest($2::text[], $3::bool[]) policy(code,active) ON service.code=policy.code
         WHERE agent.id=$1 AND agent.deleted_at IS NULL
           AND NOT EXISTS (SELECT FROM public.connections
                           WHERE service_id=service.id AND agent_id=agent.id)",
    ).bind(agent).bind(codes).bind(active).execute(connection).await?;
    Ok(())
}

pub fn register_builtin_datasets(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_dataset(GROUP, LEGACY_CONNECTIONS, &[], true, legacy_default_connections)?;
    catalogue.register_dataset(GROUP, LEGACY_CALENDAR, &[], true, legacy_calendar_provider)?;
    catalogue.register_dataset(GROUP, LEGACY_NAMES, &[LEGACY_CONNECTIONS, LEGACY_CALENDAR], true, builtin_names)?;
    catalogue.register_dataset(GROUP, MANDATORY, &["core.params.declarations", LEGACY_NAMES], true, required_services)?;
    catalogue.register_dataset(GROUP, MANDATORY_CONNECTIONS, &[MANDATORY], true, required_connections)?;
    catalogue.register_dataset(GROUP, crate::bridge_descriptions::KEY, &[MANDATORY], true,
        crate::bridge_descriptions::synchronize)
}
