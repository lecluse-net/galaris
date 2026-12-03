//! Materialize the generated Atlas target on a dedicated PostgreSQL connection.

use std::collections::BTreeSet;

use galaris_database::{
    Connection, Error, PgDatabaseError, PgErrorPosition, Postgres, Settings, Transaction, query,
    query_scalar, raw_sql,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{APPLICATION_NAME, CANONICAL_SQL, postgres, schema_plan};
use crate::enum_upgrade::Transition;
use crate::native_action::Delta;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetRequest {
    pub(crate) database: Settings,
    pub(crate) schema: String,
    pub(crate) target_sql: Option<String>,
    pub(crate) statement_timeout_ms: u32,
    #[serde(default)]
    pub(crate) nullable_columns: Vec<postgres::RequiredColumn>,
}

pub(crate) struct SchemaEvidence {
    pub(crate) raw: Value,
    pub(crate) source_fingerprint: String,
    pub(crate) required_columns: Vec<postgres::RequiredColumn>,
    pub(crate) enums: Vec<Transition>,
    pub(crate) delta: Delta,
}

pub(crate) fn validate_schema(schema: &str) -> Result<(), String> {
    let valid_schema = schema.strip_prefix("dbadmin_dev_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    });
    if !valid_schema {
        return Err("invalid DbAdmin Atlas comparison schema".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CleanupRequest {
    pub(crate) database: Settings,
    pub(crate) schema: String,
}

impl CleanupRequest {
    pub(crate) async fn cleanup(&self) -> Result<(), String> {
        validate_schema(&self.schema)?;
        let schema = postgres::identifier(&self.schema)?;
        let mut connection = self.database.connect_for_write(APPLICATION_NAME).await?;
        query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
            .persistent(false)
            .execute(&mut connection)
            .await
            .map(|_| ())
            .map_err(|error| format!("remove Atlas comparison schema: {}", self.database.diagnostic(&error)))
    }
}

impl TargetRequest {
    pub(crate) async fn evidence(&self) -> Result<SchemaEvidence, String> {
        let (raw, source_fingerprint) = self.plan_with_source().await?;
        let schema = &raw["transitions"];
        let required_columns: Vec<postgres::RequiredColumn> = serde_json::from_value(schema["required_columns"].clone())
            .map_err(|_| "invalid required columns in native schema evidence")?;
        let enums = serde_json::from_value(schema["enums"].clone())
            .map_err(|_| "invalid ENUM changes in native schema evidence")?;
        let names = |field: &str| serde_json::from_value::<BTreeSet<String>>(schema[field].clone())
            .map_err(|_| format!("invalid {field} in native schema evidence"));
        let delta = Delta {
            added_tables: names("added_tables")?,
            removed_tables: names("removed_tables")?,
            added_columns: names("added_columns")?,
            removed_columns: names("removed_columns")?,
            required_columns: required_columns.iter()
                .map(|column| format!("{}.{}", column.table, column.column)).collect(),
            definitions: serde_json::from_value(schema["definitions"].clone())
                .map_err(|_| "invalid definition changes in native schema evidence")?,
        };
        Ok(SchemaEvidence { raw, source_fingerprint, required_columns, enums, delta })
    }

    fn target_sql(&self) -> &str {
        self.target_sql.as_deref().unwrap_or(CANONICAL_SQL)
    }

    pub(crate) async fn materialize(&self) -> Result<(), String> {
        validate_schema(&self.schema)?;
        let database = &self.database;
        let mut connection = database
            .connect_for_write(APPLICATION_NAME)
            .await
            .map_err(|error| format!("Atlas target connection: {error}"))?;
        let mut transaction = connection.begin().await.map_err(|error| {
            format!(
                "begin Atlas target transaction: {}",
                database.diagnostic(&error)
            )
        })?;

        if let Err(failure) = self.prepare(&mut transaction).await {
            return match transaction.rollback().await {
                Ok(()) => Err(failure),
                Err(rollback) => Err(format!(
                    "{failure}\nrollback Atlas target: {}",
                    database.diagnostic(&rollback),
                )),
            };
        }
        transaction
            .commit()
            .await
            .map_err(|error| format!("commit Atlas target: {}", database.diagnostic(&error)))
    }

    pub(crate) async fn plan(&self) -> Result<Value, String> {
        self.plan_with_source().await.map(|(plan, _)| plan)
    }

    async fn plan_with_source(&self) -> Result<(Value, String), String> {
        validate_schema(&self.schema)?;
        if !self.nullable_columns.is_empty() {
            return Err("DbAdmin schema planning requires the canonical, unstaged target".into());
        }
        let database = &self.database;
        let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
        let mut transaction = connection.begin().await.map_err(|error| database.diagnostic(&error))?;
        let result = async {
            // A schema-only inspection never commits, even on an empty database.
            query("SET LOCAL search_path TO public")
                .execute(&mut *transaction)
                .await
                .map_err(|error| database.diagnostic(&error))?;
            let live = postgres::read_schema_catalog(&mut transaction, "public", database).await?;
            self.prepare(&mut transaction).await?;
            let target = postgres::read_schema_catalog(&mut transaction, &self.schema, database).await?;
            let hash = "SELECT pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($1, 'UTF8')), 'hex')";
            let fingerprint: String = query_scalar(hash).bind(self.target_sql()).fetch_one(&mut *transaction)
                .await.map_err(|error| database.diagnostic(&error))?;
            let source_fingerprint: String = query_scalar(hash).bind(&live).fetch_one(&mut *transaction)
                .await.map_err(|error| database.diagnostic(&error))?;
            schema_plan::compare(&live, &target, fingerprint).map(|plan| (plan, source_fingerprint))
        }.await;
        match (result, transaction.rollback().await) {
            (result, Ok(())) => result,
            (Ok(_), Err(error)) => Err(format!("rollback DbAdmin schema plan: {}", database.diagnostic(&error))),
            (Err(cause), Err(error)) => Err(format!("{cause}\nrollback DbAdmin schema plan: {}", database.diagnostic(&error))),
        }
    }

    async fn prepare(&self, transaction: &mut Transaction<'_, Postgres>) -> Result<(), String> {
        let database = &self.database;
        raw_sql("CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public; CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;")
            .execute(&mut **transaction)
            .await
            .map_err(|error| format!("install Atlas target extensions: {}", database.diagnostic(&error)))?;
        let schema = postgres::identifier(&self.schema)?;
        // The namespace is generated by DbAdmin and validated before reaching DDL.
        raw_sql(&format!("CREATE SCHEMA {schema}"))
            .execute(&mut **transaction)
            .await
            .map_err(|error| format!("create Atlas target schema: {}", database.diagnostic(&error)))?;
        query("SELECT pg_catalog.set_config('search_path', $1, true), pg_catalog.set_config('statement_timeout', $2, true)")
            .bind(format!("{schema},public"))
            .bind(self.statement_timeout_ms.to_string())
            .execute(&mut **transaction)
            .await
            .map_err(|error| format!("configure Atlas target session: {}", database.diagnostic(&error)))?;
        raw_sql(self.target_sql())
            .execute(&mut **transaction)
            .await
            .map_err(|error| self.ddl_failure(&error))?;
        let external_key: Option<String> = query_scalar(
            "SELECT c.conname::text FROM pg_catalog.pg_constraint c
             JOIN pg_catalog.pg_class source ON source.oid = c.conrelid
             JOIN pg_catalog.pg_namespace origin ON origin.oid = source.relnamespace
             JOIN pg_catalog.pg_class target ON target.oid = c.confrelid
             WHERE c.contype = 'f' AND origin.nspname = $1 AND target.relnamespace <> origin.oid
             ORDER BY c.conname LIMIT 1",
        )
            .bind(&self.schema)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|error| format!("verify Atlas comparison scope: {}", database.diagnostic(&error)))?;
        if let Some(key) = external_key {
            return Err(format!("Atlas comparison foreign key {key} references a table outside the target schema"));
        }
        for column in &self.nullable_columns {
            let table = postgres::identifier(&column.table)?;
            let name = postgres::identifier(&column.column)?;
            query(&format!("ALTER TABLE {schema}.{table} ALTER COLUMN {name} DROP NOT NULL"))
                .persistent(false)
                .execute(&mut **transaction)
                .await
                .map_err(|error| format!("stage required column {table}.{name}: {}", database.diagnostic(&error)))?;
        }
        Ok(())
    }

    fn ddl_failure(&self, error: &Error) -> String {
        let cause = self.database.diagnostic(error);
        let Some(postgres) = error
            .as_database_error()
            .and_then(|error| error.try_downcast_ref::<PgDatabaseError>())
        else {
            return format!("materialize Atlas target DDL: {cause}");
        };
        let code = postgres.code();
        if let Some(PgErrorPosition::Original(position)) = postgres.position() {
            let line = self
                .target_sql()
                .chars()
                .take(position.saturating_sub(1))
                .filter(|character| *character == '\n')
                .count()
                + 1;
            format!(
                "materialize Atlas target DDL: generated SQL line {line}, SQLSTATE {code}: {cause}"
            )
        } else {
            format!("materialize Atlas target DDL: SQLSTATE {code}: {cause}")
        }
    }
}
