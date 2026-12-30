use std::collections::BTreeMap;

use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    contraction::{Contraction, Contractions},
    ddl::{ident, qualified},
};

/// Project the public catalog of a migration that archives an old table and
/// trims obsolete columns from a retained one. The preview copies no rows.
#[derive(Clone, Copy)]
pub struct ArchiveLegacy {
    pub context: &'static str,
    pub archive_schema: &'static str,
    pub relocated: LegacyShape,
    pub current_column: &'static str,
    pub relocated_constraints: &'static [&'static str],
    pub retained: LegacyShape,
    pub retired_constraints: &'static [&'static str],
}

#[derive(Clone, Copy)]
pub struct LegacyShape {
    pub table: &'static str,
    pub columns: &'static [(&'static str, &'static str)],
    pub exact_columns: bool,
    pub forbidden_columns: &'static [&'static str],
    pub constraints: &'static [(&'static str, &'static [&'static str])],
    pub indexes: &'static [(&'static str, &'static str)],
}

impl ArchiveLegacy {
    pub(super) async fn apply(self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        let archive = ident(self.archive_schema);
        let retained = qualified("public", self.retained.table);
        let relocated = qualified("public", self.relocated.table);
        let obsolete = self
            .retained
            .columns
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>();
        let (trim, relocate): (bool, bool) = sqlx::query_as(
            "SELECT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass($1)
                        AND attnum>0 AND NOT attisdropped AND attname::text=ANY($2)),
                    to_regclass($3) IS NOT NULL AND NOT EXISTS(
                        SELECT FROM pg_attribute WHERE attrelid=to_regclass($3)
                        AND attnum>0 AND NOT attisdropped AND attname=$4)",
        )
        .bind(&retained)
        .bind(&obsolete)
        .bind(&relocated)
        .bind(self.current_column)
        .fetch_one(&mut *connection)
        .await?;
        if !trim && !relocate {
            return Ok(false);
        }
        let archive_exists: bool = sqlx::query_scalar("SELECT to_regnamespace($1) IS NOT NULL")
            .bind(self.archive_schema)
            .fetch_one(&mut *connection)
            .await?;
        if archive_exists {
            return Err(DbAdminError::Plan(format!(
                "{} found an existing archive schema {archive}",
                self.context
            )));
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "LOCK TABLE ONLY {retained} IN ACCESS EXCLUSIVE MODE"
        )))
        .execute(&mut *connection)
        .await?;
        if trim {
            self.retained.validate(connection, self.context).await?;
        }
        if relocate {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE ONLY {relocated} IN ACCESS EXCLUSIVE MODE"
            )))
            .execute(&mut *connection)
            .await?;
            self.relocated.validate(connection, self.context).await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {archive}")))
            .execute(&mut *connection)
            .await?;
        if relocate {
            sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE {relocated} SET SCHEMA {archive}")))
                .execute(&mut *connection)
                .await?;
            drop_constraints(
                connection,
                &qualified(self.archive_schema, self.relocated.table),
                self.relocated_constraints,
            )
            .await?;
        }
        if trim {
            for (index, _) in self.retained.indexes {
                let index = qualified("public", index);
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {index} RESTRICT")))
                    .execute(&mut *connection)
                    .await?;
            }
            drop_constraints(connection, &retained, self.retired_constraints).await?;
            let retired = obsolete
                .iter()
                .copied()
                .map(|column| Contraction::Column {
                    table: self.retained.table,
                    column,
                })
                .collect();
            let blockers = Contractions::new(retired).retirement_blockers(connection).await?;
            if !blockers.is_empty() {
                // Relocation and trimming are one atomic archive operation.
                return Err(DbAdminError::Plan(format!(
                    "Model contraction would affect an undeclared PostgreSQL object: {}",
                    blockers.join(", ")
                )));
            }
            for column in obsolete {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE {retained} DROP COLUMN {} RESTRICT",
                    ident(column)
                )))
                .execute(&mut *connection)
                .await?;
            }
        }
        Ok(true)
    }
}

async fn drop_constraints(
    connection: &mut PgConnection,
    table: &str,
    names: &[&str],
) -> Result<(), DbAdminError> {
    for name in names {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP CONSTRAINT {} RESTRICT",
            ident(name)
        )))
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

impl LegacyShape {
    pub async fn validate(
        self,
        connection: &mut PgConnection,
        context: &str,
    ) -> Result<(), DbAdminError> {
        let relation = qualified("public", self.table);
        let columns: Vec<(String, String)> = sqlx::query_as(
            "SELECT a.attname::text, format_type(a.atttypid,a.atttypmod)
             FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid
             WHERE a.attrelid=$1::text::regclass AND a.attnum>0 AND NOT a.attisdropped
               AND c.relkind='r' AND NOT c.relispartition
               AND NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)",
        )
        .bind(&relation)
        .fetch_all(&mut *connection)
        .await?;
        let columns: BTreeMap<_, _> = columns.into_iter().collect();
        let unexpected = |name| {
            DbAdminError::Plan(format!(
                "{context} found an unexpected definition of public.{}.{name}",
                self.table
            ))
        };
        for (name, data_type) in self.columns {
            if columns.get(*name).map(String::as_str) != Some(*data_type) {
                return Err(unexpected(name));
            }
        }
        if (self.exact_columns && columns.len() != self.columns.len())
            || self
                .forbidden_columns
                .iter()
                .any(|name| columns.contains_key(*name))
        {
            return Err(DbAdminError::Plan(format!(
                "{context} found a mixed legacy and current {} schema",
                self.table
            )));
        }

        let names = self
            .constraints
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>();
        let constraints: Vec<(String, String)> = sqlx::query_as(
            "SELECT conname::text, pg_get_constraintdef(oid) FROM pg_constraint
             WHERE conrelid=$1::text::regclass AND conname::text=ANY($2) AND convalidated",
        )
        .bind(&relation)
        .bind(names)
        .fetch_all(&mut *connection)
        .await?;
        let constraints: BTreeMap<_, _> = constraints.into_iter().collect();
        for (name, definitions) in self.constraints {
            if constraints
                .get(*name)
                .is_none_or(|definition| !definitions.contains(&definition.as_str()))
            {
                return Err(unexpected(name));
            }
        }
        if !self.indexes.is_empty() {
            let names = self
                .indexes
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>();
            let indexes: Vec<(String, String)> = sqlx::query_as(
                "SELECT i.relname::text, pg_get_indexdef(i.oid)
                 FROM pg_index x JOIN pg_class i ON i.oid=x.indexrelid
                 WHERE x.indrelid=$1::text::regclass AND i.relname::text=ANY($2)",
            )
            .bind(relation)
            .bind(names)
            .fetch_all(connection)
            .await?;
            let indexes: BTreeMap<_, _> = indexes.into_iter().collect();
            for (name, definition) in self.indexes {
                if indexes.get(*name).map(String::as_str) != Some(*definition) {
                    return Err(unexpected(name));
                }
            }
        }
        Ok(())
    }
}
