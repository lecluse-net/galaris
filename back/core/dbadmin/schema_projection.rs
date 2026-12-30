mod archive;
mod split_unique;
pub use split_unique::SplitUniqueIndex;

use sqlx::PgConnection;

use super::{
    DbAdminError,
    ddl::{ident, qualified},
};
pub use archive::{ArchiveLegacy, LegacyShape};

/// Structural work a selected preparation is expected to perform. A preview
/// runs only these typed PostgreSQL operations inside a rolled-back savepoint.
#[derive(Clone, Copy)]
pub enum SchemaProjection {
    RenameAliases(Aliases),
    RenameOwned(RenameOwned),
    RetireUnique(RetireUnique),
    SplitUniqueIndex(SplitUniqueIndex),
    ArchiveLegacy(ArchiveLegacy),
}

impl SchemaProjection {
    pub(super) async fn apply(self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        match self {
            Self::RenameAliases(aliases) => aliases.apply(connection).await,
            Self::RenameOwned(rename) => rename.apply(connection).await,
            Self::SplitUniqueIndex(index) => index.apply(connection).await,
            Self::RetireUnique(unique) => unique.apply(connection).await,
            Self::ArchiveLegacy(archive) => archive.apply(connection).await,
        }
    }
}

/// A domain rename scoped to explicitly owned tables and columns. PostgreSQL
/// preserves object identities and dependent foreign keys during the rename.
#[derive(Clone, Copy)]
pub struct RenameOwned {
    pub tables: &'static [(&'static str, &'static str)],
    pub columns: &'static [(&'static str, &'static str, &'static str)],
    pub indexes: &'static [(&'static str, &'static str, &'static str)],
    pub enum_name: (&'static str, &'static str),
}

impl RenameOwned {
    pub async fn complete(self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        for &(from, _) in self.tables {
            if relation_kind(connection, from).await?.is_some() {
                return Ok(false);
            }
        }
        let columns = Self::columns(connection).await?;
        let indexes = Self::indexes(connection).await?;
        Ok(!self.columns.iter().any(|&(table, from, _)| {
            columns.contains(&(table.to_owned(), from.to_owned()))
        }) && !self.indexes.iter().any(|&(table, from, _)| {
            indexes.contains(&(table.to_owned(), from.to_owned()))
        }) && Self::enum_labels(connection, self.enum_name.0).await?.is_none())
    }

    async fn columns(connection: &mut PgConnection) -> Result<std::collections::BTreeSet<(String, String)>, DbAdminError> {
        let rows: Vec<_> = sqlx::query_as(
            "SELECT table_name::text, column_name::text FROM information_schema.columns WHERE table_schema='public'",
        ).fetch_all(connection).await?;
        Ok(rows.into_iter().collect())
    }

    async fn indexes(connection: &mut PgConnection) -> Result<std::collections::BTreeSet<(String, String)>, DbAdminError> {
        let rows: Vec<_> = sqlx::query_as(
            "SELECT tablename::text, indexname::text FROM pg_indexes WHERE schemaname='public'",
        ).fetch_all(connection).await?;
        Ok(rows.into_iter().collect())
    }

    async fn enum_labels(connection: &mut PgConnection, name: &str) -> Result<Option<Vec<String>>, DbAdminError> {
        Ok(sqlx::query_scalar(
            "SELECT ARRAY(SELECT enumlabel::text FROM pg_enum WHERE enumtypid=t.oid ORDER BY enumsortorder)
             FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
             WHERE n.nspname='public' AND t.typname=$1 AND t.typtype='e'",
        ).bind(name).fetch_optional(connection).await?)
    }

    pub async fn apply(self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        let mut changed = false;
        for &(from, to) in self.tables {
            if relation_kind(connection, from).await?.is_none() {
                continue;
            }
            sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE {} RENAME TO {}", qualified("public", from), ident(to))))
                .execute(&mut *connection).await?;
            changed = true;
        }
        let columns = Self::columns(connection).await?;
        for &(table, from, to) in self.columns {
            if columns.contains(&(table.to_owned(), from.to_owned())) {
                sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE {} RENAME COLUMN {} TO {}",
                    qualified("public", table), ident(from), ident(to))))
                    .execute(&mut *connection).await?;
                changed = true;
            }
        }
        let indexes = Self::indexes(connection).await?;
        for &(table, from, to) in self.indexes {
            if indexes.contains(&(table.to_owned(), from.to_owned())) {
                sqlx::query(sqlx::AssertSqlSafe(format!("ALTER INDEX {} RENAME TO {}", qualified("public", from), ident(to))))
                    .execute(&mut *connection).await?;
                changed = true;
            }
        }
        let (from, to) = self.enum_name;
        if let Some(labels) = Self::enum_labels(connection, from).await? {
            if let Some(existing) = Self::enum_labels(connection, to).await? {
                if labels != existing {
                    return Err(DbAdminError::Plan(format!("Existing {from} and {to} have different enum labels")));
                }
                // A previous attempt can leave an unused destination type.
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP TYPE {} RESTRICT", qualified("public", to))))
                    .execute(&mut *connection).await?;
            }
            sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TYPE {} RENAME TO {}", qualified("public", from), ident(to))))
                .execute(connection).await?;
            changed = true;
        }
        Ok(changed)
    }
}

#[derive(Clone, Copy)]
pub struct RetireUnique {
    pub table: &'static str,
    pub names: &'static [&'static str],
    pub legacy_keys: &'static [&'static [&'static str]],
    pub retained_keys: &'static [&'static [&'static str]],
    pub unexpected: &'static str,
    pub referenced: &'static str,
}

#[derive(sqlx::FromRow)]
struct UniqueConstraint {
    name: String,
    columns: Vec<String>,
    standard_unique: bool,
}

impl RetireUnique {
    pub async fn legacy_constraint(
        self,
        connection: &mut PgConnection,
    ) -> Result<Option<String>, DbAdminError> {
        let rows = sqlx::query_as::<_, UniqueConstraint>(
            "SELECT c.conname AS name,
                ARRAY(SELECT a.attname::text
                    FROM unnest(c.conkey) WITH ORDINALITY AS k(number, position)
                    JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.number
                    ORDER BY k.position) AS columns,
                coalesce(c.contype='u' AND c.convalidated AND NOT c.condeferrable
                    AND c.conislocal AND c.coninhcount=0 AND c.conparentid=0
                    AND t.relkind='r' AND NOT t.relispartition
                    AND i.indisvalid AND i.indisready AND i.indisunique AND NOT i.indnullsnotdistinct
                    AND i.indnkeyatts=i.indnatts, false) AS standard_unique
             FROM pg_constraint c JOIN pg_class t ON t.oid=c.conrelid
             LEFT JOIN pg_index i ON i.indexrelid=c.conindid
             WHERE c.conrelid=$1::text::regclass AND c.conname::text=ANY($2)",
        )
        .bind(qualified("public", self.table))
        .bind(self.names)
        .fetch_all(connection)
        .await?;
        let matches = |constraint: &UniqueConstraint, keys: &[&[&str]]| {
            keys.iter().any(|key| {
                constraint
                    .columns
                    .iter()
                    .map(String::as_str)
                    .eq(key.iter().copied())
            })
        };
        match rows.as_slice() {
            [] => Ok(None),
            [constraint] if constraint.standard_unique && matches(constraint, self.legacy_keys) => {
                Ok(Some(constraint.name.clone()))
            }
            [constraint]
                if constraint.standard_unique && matches(constraint, self.retained_keys) =>
            {
                Ok(None)
            }
            _ => Err(DbAdminError::Message(self.unexpected)),
        }
    }

    pub async fn apply(self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        let table = qualified("public", self.table);
        sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE ONLY {table} IN ACCESS EXCLUSIVE MODE")))
            .execute(&mut *connection)
            .await?;
        let Some(name) = self.legacy_constraint(connection).await? else {
            return Ok(false);
        };
        let referenced: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_constraint dependency
             JOIN pg_constraint predecessor ON predecessor.conindid=dependency.conindid
             WHERE dependency.contype='f' AND predecessor.conrelid=$1::text::regclass
                AND predecessor.conname=$2)",
        )
        .bind(&table)
        .bind(&name)
        .fetch_one(&mut *connection)
        .await?;
        if referenced {
            return Err(DbAdminError::Message(self.referenced));
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP CONSTRAINT {} RESTRICT",
            ident(&name)
        )))
        .execute(connection)
        .await?;
        Ok(true)
    }
}

#[derive(Clone, Copy)]
pub struct Aliases {
    pub tables: &'static [(&'static str, &'static str)],
    pub columns: &'static [(&'static str, &'static str)],
    pub constraint_and_index_names: &'static [(&'static str, &'static str)],
}

impl Aliases {
    pub async fn table_names(connection: &mut PgConnection) -> Result<Vec<String>, DbAdminError> {
        Ok(
            sqlx::query_scalar("SELECT tablename FROM pg_tables WHERE schemaname='public'")
                .fetch_all(connection)
                .await?,
        )
    }

    pub async fn legacy_columns(
        self,
        connection: &mut PgConnection,
    ) -> Result<Vec<(String, String)>, DbAdminError> {
        let names = self
            .columns
            .iter()
            .map(|(from, _)| *from)
            .collect::<Vec<_>>();
        Ok(sqlx::query_as(
            "SELECT table_name, column_name FROM information_schema.columns
             WHERE table_schema='public' AND column_name::text=ANY($1)
             ORDER BY table_name, column_name",
        )
        .bind(names)
        .fetch_all(connection)
        .await?)
    }

    fn object_name(self, name: &str) -> String {
        let mut renamed = name.to_owned();
        for (old, new) in self.tables {
            renamed = renamed.replace(&format!("{old}_"), &format!("{new}_"));
        }
        for (old, new) in self.columns {
            renamed = renamed.replace(&format!("_{old}"), &format!("_{new}"));
        }
        self.constraint_and_index_names
            .iter()
            .find_map(|&(old, new)| (renamed == old).then(|| new.to_owned()))
            .unwrap_or(renamed)
    }

    pub async fn apply(self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        let existing = Self::table_names(connection).await?;
        let mut changed = false;
        for &(old, new) in self.tables {
            if !existing.iter().any(|name| name == old) {
                continue;
            }
            if relation_kind(connection, new).await?.is_some() {
                return Err(DbAdminError::Plan(format!(
                    "Schema rename refused: both public.{old} and public.{new} exist"
                )));
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE public.{} RENAME TO {}",
                ident(old),
                ident(new)
            )))
            .execute(&mut *connection)
            .await?;
            changed = true;

            let legacy_sequence = format!("{old}_id_seq");
            let sequence = format!("{new}_id_seq");
            if let Some(kind) = relation_kind(connection, &legacy_sequence).await? {
                if kind != "S" || relation_kind(connection, &sequence).await?.is_some() {
                    return Err(DbAdminError::Plan(format!(
                        "Schema rename refused: sequence collision for public.{legacy_sequence}"
                    )));
                }
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER SEQUENCE public.{} RENAME TO {}",
                    ident(&legacy_sequence),
                    ident(&sequence)
                )))
                .execute(&mut *connection)
                .await?;
            }
        }
        for (table, old) in self.legacy_columns(connection).await? {
            let Some(new) = self
                .columns
                .iter()
                .find_map(|&(source, target)| (source == old).then_some(target))
            else {
                continue;
            };
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM information_schema.columns
                 WHERE table_schema='public' AND table_name=$1 AND column_name=$2)",
            )
            .bind(&table)
            .bind(new)
            .fetch_one(&mut *connection)
            .await?;
            if exists {
                return Err(DbAdminError::Plan(format!(
                    "Schema rename refused: public.{} has both {} and {}",
                    ident(&table),
                    ident(&old),
                    ident(new)
                )));
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE public.{} RENAME COLUMN {} TO {}",
                ident(&table),
                ident(&old),
                ident(new)
            )))
            .execute(&mut *connection)
            .await?;
            changed = true;
        }

        let constraints: Vec<(String, String)> = sqlx::query_as(
            "SELECT t.relname, c.conname FROM pg_constraint c
             JOIN pg_class t ON t.oid=c.conrelid JOIN pg_namespace n ON n.oid=t.relnamespace
             WHERE n.nspname='public' ORDER BY t.relname,c.conname",
        )
        .fetch_all(&mut *connection)
        .await?;
        for (table, old) in constraints {
            let new = self.object_name(&old);
            if new != old {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE public.{} RENAME CONSTRAINT {} TO {}",
                    ident(&table),
                    ident(&old),
                    ident(&new)
                )))
                .execute(&mut *connection)
                .await?;
                changed = true;
            }
        }
        // PostgreSQL has already renamed the indexes backing renamed constraints.
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT indexname FROM pg_indexes WHERE schemaname='public' ORDER BY indexname",
        )
        .fetch_all(&mut *connection)
        .await?;
        for old in indexes {
            let new = self.object_name(&old);
            if new != old {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER INDEX public.{} RENAME TO {}",
                    ident(&old),
                    ident(&new)
                )))
                .execute(&mut *connection)
                .await?;
                changed = true;
            }
        }
        Ok(changed)
    }
}

async fn relation_kind(
    connection: &mut PgConnection,
    name: &str,
) -> Result<Option<String>, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT c.relkind::text FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
         WHERE n.nspname='public' AND c.relname=$1",
    )
    .bind(name)
    .fetch_optional(connection)
    .await?)
}
