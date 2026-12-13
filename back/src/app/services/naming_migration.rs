use std::collections::BTreeSet;

use serde_json::Value;
use sqlx::{PgConnection, types::Json};

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase},
    schema_projection::Aliases,
};

const TABLES: [(&str, &str); 3] = [
    ("tools", "services"),
    ("tool_function_state", "service_function_state"),
    (
        "tool_action_authorizations",
        "service_action_authorizations",
    ),
];
const COLUMNS: [(&str, &str); 2] = [("tool_id", "service_id"), ("tool_code", "service_code")];
pub(super) const ALIASES: Aliases = Aliases {
    tables: &TABLES,
    columns: &COLUMNS,
    constraint_and_index_names: &[
        ("uq_connection_agent_tool", "uq_connection_agent_service"),
        ("uq_tool_function", "uq_service_function"),
        ("ck_tool_function_state", "ck_service_function_state"),
        ("ck_tool_capability_kind", "ck_service_capability_kind"),
    ],
};
const PARAMS: [(&str, &str); 3] = [
    ("tools.management_scope", "services.management_scope"),
    ("tools.fileindexing", "services.fileindexing"),
    ("tools.file_indexing_mode", "services.file_indexing_mode"),
];

pub(super) const RENAME_DOMAIN: ModuleAction = ModuleAction {
    key: "app.services.rename_domain",
    phase: Phase::BeforeExpand,
    checksum: "service-identities-parameters-policies-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: |delta| {
        TABLES.iter().any(|(old, _)| delta.table_removed(old))
            || COLUMNS
                .iter()
                .any(|(old, _)| delta.column_removed_anywhere(old))
    },
    apply: |connection, _| Box::pin(rename_services(connection)),
    postcondition: |connection, _| Box::pin(complete(connection)),
};

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

async fn complete(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    let existing = Aliases::table_names(connection).await?;
    Ok(!TABLES
        .iter()
        .any(|(old, _)| existing.iter().any(|name| name == old))
        && ALIASES.legacy_columns(connection).await?.is_empty())
}

async fn rename_services(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    // Fail if the migration role would see a filtered subset of rows. This
    // setting does not grant bypass permission or change any RLS policy.
    let row_security: String = sqlx::query_scalar("SELECT current_setting('row_security')")
        .fetch_one(&mut *connection)
        .await?;
    sqlx::query("SET LOCAL row_security=off")
        .execute(&mut *connection)
        .await?;
    ALIASES.apply(connection).await?;
    let existing: BTreeSet<_> = Aliases::table_names(connection)
        .await?
        .into_iter()
        .collect();
    if existing.contains("services") {
        migrate_service_rows(connection).await?;
    }
    if existing.contains("connection_params") {
        migrate_connection_params(connection).await?;
    }
    for table in ["service_function_state", "connection_function_state"] {
        if existing.contains(table) {
            sqlx::query(&format!(
                "UPDATE public.{} SET function_name=CASE
                    WHEN function_name='tools_list' THEN 'services_list'
                    WHEN function_name='agent_tool_list' THEN 'agent_service_list'
                    ELSE 'service_admin' || substr(function_name,11) END
                 WHERE function_name IN ('tools_list','agent_tool_list') OR starts_with(function_name,'tool_admin_')",
                ident(table),
            )).execute(&mut *connection).await?;
        }
    }
    if existing.contains("privileges") {
        for (old, new) in [
            ("TOOL_ACCESS", "SERVICE_ACCESS"),
            ("TOOL_EDIT", "SERVICE_EDIT"),
        ] {
            rename_code(
                connection,
                "privileges",
                old,
                new,
                "Service privilege naming collision",
            )
            .await?;
        }
    }
    if existing.contains("privilege_list_defaults") {
        rename_code(
            connection,
            "privilege_list_defaults",
            "toolsSkills",
            "servicesSkills",
            "Service privilege category naming collision",
        )
        .await?;
    }
    if existing.contains("privilege_lists") {
        for column in ["translation_key", "display_name"] {
            sqlx::query(&format!(
                "UPDATE public.privilege_lists SET {column}='authorize.privilegeLists.defaults.servicesSkills'
                 WHERE {column}='authorize.privilegeLists.defaults.toolsSkills'",
            )).execute(&mut *connection).await?;
        }
    }
    if existing.contains("service_action_authorizations") {
        // Approvals are evidence for the original function/configuration
        // fingerprints only. Do not reinterpret a pending or approved action.
        sqlx::query("UPDATE public.service_action_authorizations SET status='invalidated' WHERE status IN ('pending','approved')")
            .execute(&mut *connection).await?;
    }
    sqlx::query("SELECT set_config('row_security',$1,true)")
        .bind(row_security)
        .execute(connection)
        .await?;
    Ok(())
}

fn rename_configuration(value: &mut Value) -> Result<bool, DbAdminError> {
    let mut changed = false;
    match value {
        Value::Object(object) => {
            for (old, new) in PARAMS {
                if let Some(value) = object.remove(old) {
                    if object.insert(new.into(), value).is_some() {
                        return Err(DbAdminError::Message(
                            "Service configuration parameter naming collision",
                        ));
                    }
                    changed = true;
                }
            }
            for value in object.values_mut() {
                changed |= rename_configuration(value)?;
            }
        }
        Value::Array(values) => {
            for value in values {
                changed |= rename_configuration(value)?;
            }
        }
        _ => {}
    }
    Ok(changed)
}

async fn migrate_service_rows(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    let collision: bool = sqlx::query_scalar(
        "SELECT count(*)>1 FROM public.services WHERE code IN ('tool_admin','service_admin')",
    )
    .fetch_one(&mut *connection)
    .await?;
    if collision {
        return Err(DbAdminError::Message(
            "Service administration identity collision",
        ));
    }
    sqlx::query("UPDATE public.services SET code='service_admin', label='ServiceAdmin' WHERE code='tool_admin'")
        .execute(&mut *connection).await?;
    let rows = sqlx::query_as::<_, (i32, Option<Json<Value>>, Option<Json<Value>>)>(
        "SELECT id, connection_schema, global_params FROM public.services ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut *connection)
    .await?;
    for (id, mut schema, mut params) in rows {
        let mut changed = false;
        for settings in [&mut schema, &mut params].into_iter().flatten() {
            changed |= rename_configuration(&mut settings.0)?;
        }
        if changed {
            sqlx::query(
                "UPDATE public.services SET connection_schema=$2, global_params=$3 WHERE id=$1",
            )
            .bind(id)
            .bind(schema)
            .bind(params)
            .execute(&mut *connection)
            .await?;
        }
    }
    Ok(())
}

async fn migrate_connection_params(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    for (old, new) in PARAMS {
        let collision: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.connection_params a JOIN public.connection_params b USING(connection_id)
             WHERE a.param_name=$1 AND b.param_name=$2)",
        ).bind(old).bind(new).fetch_one(&mut *connection).await?;
        if collision {
            return Err(DbAdminError::Message("Service parameter naming collision"));
        }
        sqlx::query("UPDATE public.connection_params SET param_name=$2 WHERE param_name=$1")
            .bind(old)
            .bind(new)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

async fn rename_code(
    connection: &mut PgConnection,
    table: &str,
    old: &str,
    new: &str,
    error: &'static str,
) -> Result<(), DbAdminError> {
    let table = ident(table);
    let collision: bool = sqlx::query_scalar(&format!(
        "SELECT count(*)>1 FROM public.{table} WHERE code IN ($1,$2)"
    ))
    .bind(old)
    .bind(new)
    .fetch_one(&mut *connection)
    .await?;
    if collision {
        return Err(DbAdminError::Message(error));
    }
    sqlx::query(&format!("UPDATE public.{table} SET code=$2 WHERE code=$1"))
        .bind(old)
        .bind(new)
        .execute(connection)
        .await?;
    Ok(())
}
