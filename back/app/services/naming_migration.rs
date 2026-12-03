//! Rename the legacy Tool domain without replacing its database objects.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde_json::Value;

const TABLES: &[(&str, &str)] = &[
    ("tools", "services"),
    ("tool_function_state", "service_function_state"),
    ("tool_action_authorizations", "service_action_authorizations"),
];
const PARAMETERS: &[(&str, &str)] = &[
    ("tools.management_scope", "services.management_scope"),
    ("tools.fileindexing", "services.fileindexing"),
    ("tools.file_indexing_mode", "services.file_indexing_mode"),
];

struct RenameDomain;

impl NativeAction for RenameDomain {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.services.rename_domain",
            phase: "before_expand",
            checksum: "service-identities-parameters-policies-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: &[
                Trigger::TableRemoved("tools"),
                Trigger::TableRemoved("tool_function_state"),
                Trigger::TableRemoved("tool_action_authorizations"),
                Trigger::ColumnRemovedName("tool_id"),
                Trigger::ColumnRemovedName("tool_code"),
            ],
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let tables = tables(tx, database).await?;
        Ok(!TABLES.iter().any(|(old, _)| tables.contains(*old)) && legacy_columns(tx, database).await?.is_empty())
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        let tables = rename_schema(tx, database).await?;
        if tables.contains("services") {
            rename_service_configs(tx, database).await?;
        }
        if tables.contains("connection_params") {
            rename_connection_params(tx, database).await?;
        }
        for table in ["service_function_state", "connection_function_state"] {
            if tables.contains(table) {
                let table = identifier(table);
                execute(tx, database, "rename Service function policies", &format!(
                    "UPDATE public.{table} SET function_name = CASE
                        WHEN starts_with(function_name, 'tool_admin_') THEN 'service_admin' || substr(function_name, 11)
                        WHEN function_name = 'tools_list' THEN 'services_list'
                        ELSE 'agent_service_list'
                    END
                    WHERE starts_with(function_name, 'tool_admin_') OR function_name IN ('tools_list', 'agent_tool_list')",
                )).await?;
            }
        }
        rename_privileges(tx, database, &tables).await?;
        if tables.contains("service_action_authorizations") {
            // An open approval was bound to exact old fingerprints. Keep
            // its evidence and references but never reinterpret the approval.
            execute(tx, database, "invalidate open legacy Service authorizations",
                "UPDATE public.service_action_authorizations SET status = 'invalidated'
                 WHERE status IN ('pending', 'approved')").await?;
        }
        Ok(())
    }
}

fn identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str,
) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map(|_| ())
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn tables(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<BTreeSet<String>, String> {
    query_scalar("SELECT tablename::text FROM pg_catalog.pg_tables WHERE schemaname = 'public'")
        .fetch_all(&mut **tx).await.map(|tables| tables.into_iter().collect())
        .map_err(|error| sql_diagnostic(database, "read public Service migration tables", &error))
}

async fn legacy_columns(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<Vec<(String, String)>, String> {
    let rows = query(
        "SELECT table_name::text AS table_name, column_name::text AS column_name FROM information_schema.columns
         WHERE table_schema = 'public' AND column_name IN ('tool_id', 'tool_code')
         ORDER BY table_name, column_name",
    ).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read legacy Service columns", &error))?;
    rows.iter().map(|row| Ok((row.try_get("table_name")?, row.try_get("column_name")?))).collect::<Result<_, _>>()
        .map_err(|error| sql_diagnostic(database, "decode legacy Service columns", &error))
}

async fn rename_schema(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<BTreeSet<String>, String> {
    let mut existing = tables(tx, database).await?;
    for (old, new) in TABLES {
        if !existing.contains(*old) {
            continue;
        }
        if existing.contains(*new) {
            return Err(format!("Service rename refused: both {old} and {new} exist"));
        }
        execute(tx, database, "rename legacy Service table", &format!(
            "ALTER TABLE public.{} RENAME TO {}", identifier(old), identifier(new),
        )).await?;
        let old_sequence = format!("{old}_id_seq");
        let has_sequence: bool = query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{old_sequence}")).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "find legacy Service identity sequence", &error))?;
        if has_sequence {
            execute(tx, database, "rename legacy Service identity sequence", &format!(
                "ALTER SEQUENCE public.{} RENAME TO {}", identifier(&old_sequence), identifier(&format!("{new}_id_seq")),
            )).await?;
        }
        existing.remove(*old);
        existing.insert((*new).into());
    }
    for (table, old) in legacy_columns(tx, database).await? {
        let new = match old.as_str() {
            "tool_id" => "service_id",
            "tool_code" => "service_code",
            _ => return Err("unrecognized historical Service column".into()),
        };
        let collision: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.columns
                 WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)",
        ).bind(&table).bind(new).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "look for conflicting Service columns", &error))?;
        if collision {
            return Err("Service rename refused: both legacy and destination columns exist".into());
        }
        execute(tx, database, "rename legacy Service column", &format!(
            "ALTER TABLE public.{} RENAME COLUMN {} TO {}", identifier(&table), identifier(&old), identifier(new),
        )).await?;
    }
    rename_metadata(tx, database).await?;
    Ok(existing)
}

fn metadata_name(name: &str) -> String {
    let mut renamed = name.to_owned();
    for (old, new) in TABLES {
        renamed = renamed.replace(&format!("{old}_"), &format!("{new}_"));
    }
    renamed = renamed.replace("_tool_id", "_service_id").replace("_tool_code", "_service_code");
    match renamed.as_str() {
        "uq_connection_agent_tool" => "uq_connection_agent_service".into(),
        "uq_tool_function" => "uq_service_function".into(),
        "ck_tool_function_state" => "ck_service_function_state".into(),
        "ck_tool_capability_kind" => "ck_service_capability_kind".into(),
        _ => renamed,
    }
}

async fn rename_metadata(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    // Keep relation OIDs and backing structures. Rebuilding foreign keys or
    // large indexes just for their names would scan unrelated application data.
    let constraints = query(
        "SELECT t.relname::text AS relation, c.conname::text AS name
         FROM pg_catalog.pg_constraint c
         JOIN pg_catalog.pg_class t ON t.oid = c.conrelid
         JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
         WHERE n.nspname = 'public' ORDER BY t.relname, c.conname",
    ).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Service constraints", &error))?;
    for row in constraints {
        let decode = |error| sql_diagnostic(database, "decode Service constraint names", &error);
        let table: &str = row.try_get("relation").map_err(decode)?;
        let name: &str = row.try_get("name").map_err(decode)?;
        let target = metadata_name(name);
        if target != name {
            execute(tx, database, "rename legacy Service constraint", &format!(
                "ALTER TABLE public.{} RENAME CONSTRAINT {} TO {}", identifier(table), identifier(name), identifier(&target),
            )).await?;
        }
    }
    // Constraint-backed indexes were already renamed with their constraint.
    let indexes: Vec<String> = query_scalar(
        "SELECT indexname::text FROM pg_catalog.pg_indexes WHERE schemaname = 'public' ORDER BY indexname",
    ).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Service indexes", &error))?;
    for name in indexes {
        let target = metadata_name(&name);
        if target != name {
            execute(tx, database, "rename legacy Service index", &format!(
                "ALTER INDEX public.{} RENAME TO {}", identifier(&name), identifier(&target),
            )).await?;
        }
    }
    Ok(())
}

fn rename_config(value: &Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(values.iter().map(rename_config).collect()),
        Value::Object(object) => Value::Object(object.iter().filter_map(|(key, value)| {
            let target = PARAMETERS.iter().find_map(|(old, new)| (*old == key.as_str()).then_some(*new));
            if target.is_some_and(|new| object.contains_key(new)) {
                // JSONB returns the longer canonical key after the old
                // spelling to the legacy dict; explicit precedence is stable.
                return None;
            }
            Some((target.unwrap_or(key).to_owned(), rename_config(value)))
        }).collect()),
        _ => value.clone(),
    }
}

async fn rename_service_configs(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    let collision: bool = query_scalar(
        "SELECT count(*) > 1 FROM public.services WHERE code IN ('tool_admin', 'service_admin')",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "look for conflicting Service administration identities", &error))?;
    if collision {
        return Err("Service administration identity collision".into());
    }
    execute(tx, database, "rename the legacy Service administration identity",
        "UPDATE public.services SET code = 'service_admin', label = 'ServiceAdmin' WHERE code = 'tool_admin'").await?;
    let rows = query("SELECT id, connection_schema, global_params FROM public.services")
        .fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Service configurations for naming migration", &error))?;
    for row in rows {
        let decode = |error| sql_diagnostic(database, "decode legacy Service configuration", &error);
        let id: i32 = row.try_get("id").map_err(decode)?;
        let schema: Option<Value> = row.try_get("connection_schema").map_err(decode)?;
        let params: Option<Value> = row.try_get("global_params").map_err(decode)?;
        let schema = schema.as_ref().unwrap_or(&Value::Null);
        let params = params.as_ref().unwrap_or(&Value::Null);
        let renamed_schema = rename_config(schema);
        let renamed_params = rename_config(params);
        if &renamed_schema != schema || &renamed_params != params {
            query("UPDATE public.services SET connection_schema = $2, global_params = $3 WHERE id = $1")
                .bind(id).bind(renamed_schema).bind(renamed_params).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "rename legacy Service configuration keys", &error))?;
        }
    }
    Ok(())
}

async fn rename_connection_params(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    for (old, new) in PARAMETERS {
        let collision: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.connection_params a
                 JOIN public.connection_params b ON a.connection_id = b.connection_id
                 WHERE a.param_name = $1 AND b.param_name = $2)",
        ).bind(*old).bind(*new).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "look for conflicting Service connection parameters", &error))?;
        if collision {
            return Err("Service parameter naming collision".into());
        }
        query("UPDATE public.connection_params SET param_name = $2 WHERE param_name = $1")
            .bind(*old).bind(*new).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "rename legacy Service connection parameters", &error))?;
    }
    Ok(())
}

async fn rename_privileges(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, tables: &BTreeSet<String>,
) -> Result<(), String> {
    if tables.contains("privileges") {
        for (old, new) in [("TOOL_ACCESS", "SERVICE_ACCESS"), ("TOOL_EDIT", "SERVICE_EDIT")] {
            let collision: bool = query_scalar(
                "SELECT EXISTS(SELECT 1 FROM public.privileges WHERE code = $1)
                        AND EXISTS(SELECT 1 FROM public.privileges WHERE code = $2)",
            ).bind(old).bind(new).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "look for conflicting Service privilege codes", &error))?;
            if collision {
                return Err("Service privilege naming collision".into());
            }
            query("UPDATE public.privileges SET code = $2 WHERE code = $1")
                .bind(old).bind(new).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "rename legacy Service privilege codes", &error))?;
        }
    }
    if tables.contains("privilege_list_defaults") {
        let collision: bool = query_scalar(
            "SELECT count(*) > 1 FROM public.privilege_list_defaults WHERE code IN ('toolsSkills', 'servicesSkills')",
        ).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "look for conflicting Service privilege categories", &error))?;
        if collision {
            return Err("Service privilege category naming collision".into());
        }
        execute(tx, database, "rename the legacy Service privilege category",
            "UPDATE public.privilege_list_defaults SET code = 'servicesSkills' WHERE code = 'toolsSkills'").await?;
    }
    if tables.contains("privilege_lists") {
        execute(tx, database, "rename legacy Service privilege list translation keys",
            "UPDATE public.privilege_lists SET translation_key = 'authorize.privilegeLists.defaults.servicesSkills'
             WHERE translation_key = 'authorize.privilegeLists.defaults.toolsSkills'").await?;
        execute(tx, database, "rename legacy Service privilege list display keys",
            "UPDATE public.privilege_lists SET display_name = 'authorize.privilegeLists.defaults.servicesSkills'
             WHERE display_name = 'authorize.privilegeLists.defaults.toolsSkills'").await?;
    }
    Ok(())
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.services.naming", RenameDomain)
}
