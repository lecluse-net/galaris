use sqlx::PgConnection;

use super::{DbAdminError, ident, qualified};

/// Replace an exact legacy unique index with two partial indexes. Both the
/// preview and the migration validate the same catalogue facts under lock.
#[derive(Clone, Copy)]
pub struct SplitUniqueIndex {
    pub table: &'static str,
    pub original: &'static str,
    pub additional: &'static str,
    // Canonical PostgreSQL btree definitions after the access method.
    pub legacy: &'static str,
    pub previous_pair: (&'static str, &'static str),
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
        if original.as_deref().is_some_and(|sql| self.matches_definition(sql, self.original, self.previous_pair.0))
            && additional.as_deref().is_some_and(|sql| self.matches_definition(sql, self.additional, self.previous_pair.1))
        {
            return Ok(false);
        }
        if additional.as_deref().is_some_and(|definition| {
            !self.matches_definition(definition, self.additional, self.complement)
        }) {
            return Err(DbAdminError::Message(self.unexpected));
        }
        match original.as_deref() {
            Some(sql) if self.matches_definition(sql, self.original, self.replacement) => Ok(additional.is_some()),
            Some(sql) if self.matches_definition(sql, self.original, self.legacy) => Ok(false),
            _ => Err(DbAdminError::Message(self.unexpected)),
        }
    }

    pub async fn apply(self, db: &mut PgConnection) -> Result<bool, DbAdminError> {
        let table = qualified("public", self.table);
        sqlx::query(&format!("LOCK TABLE ONLY {table} IN ACCESS EXCLUSIVE MODE"))
            .execute(&mut *db).await?;
        if self.complete(db).await? {
            return Ok(false);
        }
        if !self.definition(db, self.original).await?.as_deref().is_some_and(|definition| {
            self.matches_definition(definition, self.original, self.legacy)
                || self.matches_definition(definition, self.original, self.previous_pair.0)
        }) {
            return Err(DbAdminError::Message(self.unexpected));
        }
        // Build both replacements before releasing uniqueness.
        let pending = format!("{}_dbadmin_new", self.original);
        sqlx::query(&format!("CREATE UNIQUE INDEX {} ON {table} {}", ident(&pending), self.replacement))
            .execute(&mut *db).await?;
        if let Some(definition) = self.definition(db, self.additional).await? {
            if self.matches_definition(&definition, self.additional, self.previous_pair.1) {
                let second = format!("{}_dbadmin_new", self.additional);
                sqlx::query(&format!("CREATE UNIQUE INDEX {} ON {table} {}", ident(&second), self.complement))
                    .execute(&mut *db).await?;
                sqlx::query(&format!("DROP INDEX {} RESTRICT", qualified("public", self.additional)))
                    .execute(&mut *db).await?;
                sqlx::query(&format!("ALTER INDEX {} RENAME TO {}", qualified("public", &second), ident(self.additional)))
                    .execute(&mut *db).await?;
            }
        } else {
            sqlx::query(&format!("CREATE UNIQUE INDEX {} ON {table} {}", ident(self.additional), self.complement))
                .execute(&mut *db).await?;
        }
        sqlx::query(&format!("DROP INDEX {} RESTRICT", qualified("public", self.original)))
            .execute(&mut *db).await?;
        sqlx::query(&format!("ALTER INDEX {} RENAME TO {}", qualified("public", &pending), ident(self.original)))
            .execute(&mut *db).await?;
        Ok(true)
    }
}
