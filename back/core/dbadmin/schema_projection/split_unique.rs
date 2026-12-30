use sqlx::PgConnection;

use super::{DbAdminError, ident, qualified};

/// Reconcile the two named unique indexes with the installed model. Both the
/// preview and the migration validate the same catalogue facts under lock.
#[derive(Clone, Copy)]
pub struct SplitUniqueIndex {
    pub table: &'static str,
    pub original: &'static str,
    pub additional: &'static str,
    // Canonical PostgreSQL btree definitions after the access method.
    pub replacement: &'static str,
    pub complement: &'static str,
    pub unexpected: &'static str,
}

impl SplitUniqueIndex {
    async fn definition(self, db: &mut PgConnection, name: &str) -> Result<Option<String>, DbAdminError> {
        let row: Option<Option<String>> = sqlx::query_scalar(
            "SELECT CASE WHEN i.indrelid = to_regclass($2)
                         AND i.indisvalid AND i.indisready AND i.indislive AND i.indisunique
                         AND NOT i.indisclustered AND NOT i.indisreplident
                         AND c.reltablespace = 0 AND c.reloptions IS NULL
                       THEN pg_get_indexdef(c.oid) END
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_index i ON i.indexrelid = c.oid
             WHERE n.nspname = 'public' AND c.relname = $1",
        )
        .bind(name)
        .bind(qualified("public", self.table))
        .fetch_optional(db)
        .await?;
        row.map(|definition| definition.ok_or(DbAdminError::Message(self.unexpected)))
            .transpose()
    }

    pub(crate) fn matches_definition(self, actual: &str, name: &str, suffix: &str) -> bool {
        let Some(rest) = actual.strip_prefix(&format!("CREATE UNIQUE INDEX {name} ON ")) else {
            return false;
        };
        rest.strip_prefix("public.").unwrap_or(rest) == format!("{} USING btree {suffix}", self.table)
    }

    pub async fn complete(self, db: &mut PgConnection) -> Result<bool, DbAdminError> {
        let original = self.definition(db, self.original).await?;
        let additional = self.definition(db, self.additional).await?;
        Ok(original.as_deref().is_some_and(|sql| self.matches_definition(sql, self.original, self.replacement))
            && additional.as_deref().is_some_and(|sql| self.matches_definition(sql, self.additional, self.complement)))
    }

    pub async fn apply(self, db: &mut PgConnection) -> Result<bool, DbAdminError> {
        let table = qualified("public", self.table);
        sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE ONLY {table} IN ACCESS EXCLUSIVE MODE")))
            .execute(&mut *db).await?;
        // Build every required replacement before releasing uniqueness. A
        // conflict rolls the entire operation back, including temporary indexes.
        let mut replacements = Vec::new();
        for (name, suffix) in [(self.original, self.replacement), (self.additional, self.complement)] {
            let current = self.definition(db, name).await?;
            if current.as_deref().is_some_and(|sql| self.matches_definition(sql, name, suffix)) {
                continue;
            }
            let pending = format!("dbadmin_index_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE UNIQUE INDEX {} ON {table} {suffix}", ident(&pending))))
                .execute(&mut *db).await?;
            replacements.push((name, pending, current.is_some()));
        }
        for (name, pending, exists) in &replacements {
            if *exists {
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {} RESTRICT", qualified("public", name))))
                    .execute(&mut *db).await?;
            }
            sqlx::query(sqlx::AssertSqlSafe(format!("ALTER INDEX {} RENAME TO {}", qualified("public", pending), ident(name))))
                .execute(&mut *db).await?;
        }
        Ok(!replacements.is_empty())
    }
}
