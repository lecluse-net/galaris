use serde::Serialize;
use sqlx::PgConnection;

use super::{ident, qualified};
use crate::core::dbadmin::DbAdminError;

mod replacement;
mod clones;
pub(in crate::core::dbadmin) use clones::{CloneMetadata, TriggerIdentity, inspect_clones};
pub(in crate::core::dbadmin) use replacement::{
    Replacement, ReplacementOptions, ReplacementTarget, Transition,
};

/// Protect a caller's rollback-only transaction or savepoint before running DDL.
pub(in crate::core::dbadmin) async fn protect_simulated_ddl(
    connection: &mut PgConnection,
) -> Result<(), DbAdminError> {
    let setting: Option<String> =
        sqlx::query_scalar("SELECT pg_catalog.current_setting('event_triggers',true)")
            .fetch_one(&mut *connection)
            .await?;
    if setting.as_deref() == Some("off") {
        return Ok(());
    }
    if setting.is_some()
        && sqlx::query_scalar::<_, bool>(
            "SELECT pg_catalog.has_parameter_privilege(current_user,'event_triggers','SET')",
        )
        .fetch_one(&mut *connection)
        .await?
    {
        // A simulated statement can still have nontransactional trigger effects.
        // Rolling back the caller's savepoint also restores this local setting.
        sqlx::query("SET LOCAL event_triggers=off")
            .execute(connection)
            .await?;
        return Ok(());
    }

    let enabled: Option<String> = sqlx::query_scalar(
        "SELECT evtname::text FROM pg_catalog.pg_event_trigger
         WHERE evtevent IN ('ddl_command_start','ddl_command_end','sql_drop','table_rewrite')
           AND (evtenabled='A'
                OR (evtenabled='R' AND pg_catalog.current_setting('session_replication_role')='replica')
                OR (evtenabled='O' AND pg_catalog.current_setting('session_replication_role')<>'replica'))
         ORDER BY evtname LIMIT 1",
    )
    .fetch_optional(connection)
    .await?;
    if let Some(name) = enabled {
        let reason = if setting.is_some() {
            "requires SET on event_triggers"
        } else {
            "this PostgreSQL server does not provide the event_triggers setting"
        };
        return Err(DbAdminError::Plan(format!(
            "Schema preview refused while PostgreSQL event trigger {name} is enabled: {reason}"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TriggerMode {
    Enabled,
    Disabled,
    Replica,
    Always,
}

impl TriggerMode {
    pub(in crate::core::dbadmin) fn from_code(code: &str) -> Result<Self, DbAdminError> {
        match code {
            "O" => Ok(Self::Enabled),
            "D" => Ok(Self::Disabled),
            "R" => Ok(Self::Replica),
            "A" => Ok(Self::Always),
            _ => Err(DbAdminError::Message("Unknown PostgreSQL trigger mode")),
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::Enabled => "O",
            Self::Disabled => "D",
            Self::Replica => "R",
            Self::Always => "A",
        }
    }

    pub(in crate::core::dbadmin) fn action(self) -> &'static str {
        match self {
            Self::Enabled => "ENABLE",
            Self::Disabled => "DISABLE",
            Self::Replica => "ENABLE REPLICA",
            Self::Always => "ENABLE ALWAYS",
        }
    }
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct Trigger {
    pub schema: String,
    pub table: String,
    pub name: String,
    oid: i64,
    relation_kind: String,
    mode: String,
}

impl Trigger {
    pub(in crate::core::dbadmin) fn identity(&self) -> String {
        format!(
            "{}.{}",
            qualified(&self.schema, &self.table),
            ident(&self.name)
        )
    }

    pub(in crate::core::dbadmin) fn mode(&self) -> Result<TriggerMode, DbAdminError> {
        TriggerMode::from_code(&self.mode)
    }

    pub(in crate::core::dbadmin) fn validate_change(&self) -> Result<(), DbAdminError> {
        if matches!(self.relation_kind.as_str(), "r" | "p" | "f") {
            Ok(())
        } else {
            Err(DbAdminError::Plan(format!(
                "PostgreSQL cannot change the mode of trigger {} on this relation kind",
                self.identity()
            )))
        }
    }

    pub(in crate::core::dbadmin) async fn set_mode(
        &self,
        connection: &mut PgConnection,
        target: TriggerMode,
    ) -> Result<(), DbAdminError> {
        let table = qualified(&self.schema, &self.table);
        let name = ident(&self.name);
        let action = target.action();
        // The lock acquired by ALTER TABLE also works on foreign tables.
        // ONLY confines the action to the physical relation in the selection.
        sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE ONLY {table} {action} TRIGGER {name}")))
            .execute(&mut *connection)
            .await
            .map_err(|error| {
                DbAdminError::Plan(format!(
                    "Could not change trigger {}: {}",
                    self.identity(),
                    DbAdminError::from(error)
                ))
            })?;
        // Reject a replacement or rename between enumeration and locking.
        // The surrounding transaction rolls back every change in that case.
        let unchanged_identity: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_catalog.pg_trigger t
              JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
              JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
              WHERE t.oid = $1::bigint::oid
                AND n.nspname = $2 AND c.relname = $3 AND t.tgname = $4
                AND NOT t.tgisinternal AND t.tgenabled::text = $5)",
        )
        .bind(self.oid)
        .bind(&self.schema)
        .bind(&self.table)
        .bind(&self.name)
        .bind(target.code())
        .fetch_one(connection)
        .await?;
        if !unchanged_identity {
            return Err(DbAdminError::Plan(format!(
                "Trigger {} changed while the operation was running",
                self.identity()
            )));
        }
        Ok(())
    }
}

pub(in crate::core::dbadmin) async fn first_missing_schema(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<Option<String>, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT requested.name FROM unnest($1::text[]) AS requested(name)
         WHERE NOT EXISTS (SELECT FROM pg_catalog.pg_namespace n WHERE n.nspname = requested.name)
         ORDER BY requested.name LIMIT 1",
    )
    .bind(schemas)
    .fetch_optional(connection)
    .await?)
}

pub(in crate::core::dbadmin) async fn user_triggers(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<Vec<Trigger>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT n.nspname::text AS schema, c.relname::text AS table, t.tgname::text AS name,
            t.oid::bigint AS oid, c.relkind::text AS relation_kind, t.tgenabled::text AS mode
         FROM pg_catalog.pg_trigger t
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname::text = ANY($1) AND NOT t.tgisinternal
         ORDER BY n.nspname, c.relname, t.tgname",
    )
    .bind(schemas)
    .fetch_all(connection)
    .await?)
}
use std::collections::BTreeMap;


pub(in crate::core::dbadmin) async fn root_comments(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<(String, String), String>, DbAdminError> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, t.tgname::text, d.description
         FROM pg_catalog.pg_trigger t
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_catalog.pg_description d ON d.classoid = 'pg_catalog.pg_trigger'::regclass
            AND d.objoid = t.oid AND d.objsubid = 0
         WHERE n.nspname = $1 AND NOT t.tgisinternal AND t.tgparentid = 0",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows.into_iter().map(|(table, trigger, comment)| ((table, trigger), comment)).collect())
}
