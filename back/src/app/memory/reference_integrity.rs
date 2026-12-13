//! Prepare the old Memory references before DbAdmin validates their target constraints.

use sqlx::{FromRow, PgConnection};

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{DefinitionChange, DefinitionKind, ModuleAction, Phase},
};

pub(super) const PREPARE: ModuleAction = ModuleAction {
    key: "app.memory.reference_integrity",
    phase: Phase::BeforeExpand,
    checksum: "preserve-urls-and-orphan-task-audit-v2",
    compatible_checksums: &["preserve-urls-and-orphan-task-audit-v1"],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: |delta| delta.definitions().iter().any(activates),
    apply: |db, _| Box::pin(async move { repair(db, true).await.map(|_| ()) }),
    postcondition: |db, _| Box::pin(repair(db, false)),
};

fn activates(change: &DefinitionChange<'_>) -> bool {
    change.target_definition.is_some()
        && matches!(
            (change.table_name, change.object_name, change.kind),
            (
                "memory_urls",
                "uq_memory_urls_node_url",
                DefinitionKind::Index
            ) | (
                "memory_items",
                "fk_memory_items_primary_url",
                DefinitionKind::ForeignKey
            ) | ("memory_usages", _, DefinitionKind::ForeignKey)
        )
}

#[derive(FromRow)]
struct Inputs {
    urls: bool,
    primary_url: bool,
    catalog_url: bool,
    task_id: bool,
    work_id: bool,
    tasks: bool,
    work: bool,
    audit_type: Option<String>,
    legacy_audit: bool,
}

const AUDIT: &str = "galaris_migration.memory_usage_orphan_tasks";

impl Inputs {
    async fn read(db: &mut PgConnection) -> Result<Self, DbAdminError> {
        let inputs: Self = sqlx::query_as(
            "SELECT to_regclass('public.memory_urls') IS NOT NULL AS urls,
              EXISTS (SELECT FROM pg_catalog.pg_attribute
                WHERE attrelid=to_regclass('public.memory_items') AND attname='primary_url' AND NOT attisdropped) AS primary_url,
              EXISTS (SELECT FROM pg_catalog.pg_attribute
                WHERE attrelid=to_regclass('public.file_catalog_entries') AND attname='memory_url_id' AND NOT attisdropped) AS catalog_url,
              EXISTS (SELECT FROM pg_catalog.pg_attribute
                WHERE attrelid=to_regclass('public.memory_usages') AND attname='task_id' AND NOT attisdropped) AS task_id,
              EXISTS (SELECT FROM pg_catalog.pg_attribute
                WHERE attrelid=to_regclass('public.memory_usages') AND attname='work_id' AND NOT attisdropped) AS work_id,
              to_regclass('public.tasks') IS NOT NULL AS tasks,
              to_regclass('public.work') IS NOT NULL AS work,
              (SELECT relkind::text FROM pg_catalog.pg_class WHERE oid=to_regclass($1)) AS audit_type,
              EXISTS (SELECT FROM pg_catalog.pg_attribute
                WHERE attrelid=to_regclass($1) AND attname='usage_id' AND NOT attisdropped) AS legacy_audit",
        )
        .bind(AUDIT)
        .fetch_one(db)
        .await?;
        if inputs.audit_type.as_deref().is_some_and(|kind| kind != "r") {
            return Err(DbAdminError::Message(
                "The Memory usage audit archive must be an ordinary table",
            ));
        }
        Ok(inputs)
    }

    fn usage(&self) -> Result<Option<UsageReference>, DbAdminError> {
        // Before Work's own rename this is Task; a replay after the rename
        // must use Work. An unrecognizable source must not null every usage.
        let (column, table) = match (self.task_id, self.work_id, self.tasks, self.work) {
            (false, false, _, _) => return Ok(None),
            (true, false, true, _) => ("task_id", "tasks"),
            (false, true, _, true) => ("work_id", "work"),
            _ => {
                return Err(DbAdminError::Message(
                    "The Memory usage source does not identify a unique Task/Work reference",
                ));
            }
        };
        Ok(Some(UsageReference { column, table }))
    }
}

struct UsageReference {
    column: &'static str,
    table: &'static str,
}

impl UsageReference {
    fn orphans(&self) -> String {
        format!(
            "usage.{column} IS NOT NULL AND NOT EXISTS
                 (SELECT FROM public.{table} parent WHERE parent.id=usage.{column})",
            column = self.column,
            table = self.table,
        )
    }

    async fn has_orphans(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT FROM public.memory_usages usage WHERE {})",
            self.orphans(),
        ))
        .fetch_one(db)
        .await
    }

    async fn archive_orphans(&self, db: &mut PgConnection) -> Result<(), DbAdminError> {
        if !self.has_orphans(db).await? {
            return Ok(());
        }
        sqlx::query("CREATE SCHEMA IF NOT EXISTS galaris_migration")
            .execute(&mut *db)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE IF NOT EXISTS {AUDIT} (id uuid PRIMARY KEY, task_ref uuid NOT NULL)",
        ))
        .execute(&mut *db)
        .await?;
        let condition = self.orphans();
        let column = self.column;
        sqlx::query(&format!(
            "INSERT INTO {AUDIT}(id,task_ref)
                 SELECT usage.id,usage.{column} FROM public.memory_usages usage
                 WHERE {condition} ON CONFLICT(id) DO NOTHING",
        ))
        .execute(&mut *db)
        .await?;
        let conflict: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT FROM public.memory_usages usage
                 JOIN {AUDIT} audit ON audit.id=usage.id
                 WHERE ({condition}) AND audit.task_ref IS DISTINCT FROM usage.{column})",
        ))
        .fetch_one(&mut *db)
        .await?;
        if conflict {
            return Err(DbAdminError::Message(
                "The Memory usage audit archive conflicts with legacy reference data",
            ));
        }
        // Never clear a reference whose exact historical UUID was not stored.
        sqlx::query(&format!(
            "UPDATE public.memory_usages usage SET {column}=NULL
             WHERE ({condition}) AND EXISTS (SELECT FROM {AUDIT} audit
                   WHERE audit.id=usage.id AND audit.task_ref=usage.{column})",
        ))
        .execute(db)
        .await?;
        Ok(())
    }
}

async fn repair(db: &mut PgConnection, apply: bool) -> Result<bool, DbAdminError> {
    // Fail if the migration connection cannot see the data. A filtered query
    // is not evidence that constraints can be applied without losing rows.
    let row_security: String = sqlx::query_scalar("SELECT current_setting('row_security')")
        .fetch_one(&mut *db)
        .await?;
    sqlx::query("SET LOCAL row_security=off")
        .execute(&mut *db)
        .await?;

    let inputs = Inputs::read(db).await?;
    if apply {
        if inputs.legacy_audit {
            sqlx::query(&format!("ALTER TABLE {AUDIT} RENAME COLUMN usage_id TO id"))
                .execute(&mut *db)
                .await?;
        }
        if let Some(usage) = inputs.usage()? {
            usage.archive_orphans(db).await?;
        }
        prepare_locations(db, &inputs).await?;
    }
    let checked = if apply {
        Inputs::read(db).await?
    } else {
        inputs
    };
    let prepared = references_prepared(db, &checked).await?;
    sqlx::query("SELECT set_config('row_security',$1,true)")
        .bind(row_security)
        .execute(db)
        .await?;
    Ok(prepared)
}

async fn prepare_locations(db: &mut PgConnection, inputs: &Inputs) -> Result<(), sqlx::Error> {
    if inputs.primary_url {
        sqlx::query("UPDATE public.memory_items SET primary_url=NULL WHERE btrim(primary_url)=''")
            .execute(&mut *db)
            .await?;
    }
    if !inputs.urls {
        return Ok(());
    }
    if inputs.catalog_url {
        sqlx::query(
            "UPDATE public.file_catalog_entries entry SET memory_url_id=NULL
             WHERE EXISTS (SELECT FROM public.memory_urls location
                 WHERE location.id=entry.memory_url_id AND btrim(location.url)='')",
        )
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "WITH locations AS (SELECT id,first_value(id) OVER
                 (PARTITION BY memory_node_id,url ORDER BY id) canonical
                 FROM public.memory_urls WHERE btrim(url)<>'')
             UPDATE public.file_catalog_entries entry SET memory_url_id=locations.canonical
             FROM locations WHERE entry.memory_url_id=locations.id AND locations.id<>locations.canonical",
        )
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("DELETE FROM public.memory_urls WHERE btrim(url)=''")
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "WITH locations AS (SELECT id,row_number() OVER (PARTITION BY memory_node_id,url ORDER BY id) rank
             FROM public.memory_urls)
         DELETE FROM public.memory_urls duplicate USING locations
         WHERE duplicate.id=locations.id AND locations.rank>1",
    )
    .execute(&mut *db)
    .await?;
    if inputs.primary_url {
        sqlx::query(
            "INSERT INTO public.memory_urls(id,memory_node_id,url)
             SELECT gen_random_uuid(),node.id,node.primary_url FROM public.memory_items node
             WHERE node.primary_url IS NOT NULL AND NOT EXISTS (
               SELECT FROM public.memory_urls WHERE memory_node_id=node.id AND url=node.primary_url)",
        )
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn references_prepared(db: &mut PgConnection, inputs: &Inputs) -> Result<bool, DbAdminError> {
    if inputs.legacy_audit {
        return Ok(false);
    }
    if let Some(usage) = inputs.usage()? {
        if usage.has_orphans(db).await? {
            return Ok(false);
        }
    }
    if !inputs.urls {
        // A newly created URL table cannot satisfy a pre-existing nonempty
        // primary reference. Leave its source in place and stop convergence.
        return if inputs.primary_url {
            Ok(sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT FROM public.memory_items WHERE primary_url IS NOT NULL)",
            )
            .fetch_one(db)
            .await?)
        } else {
            Ok(true)
        };
    }
    let invalid_locations: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.memory_urls GROUP BY memory_node_id,url HAVING count(*)>1)
             OR EXISTS (SELECT FROM public.memory_urls WHERE btrim(url)='')",
    )
    .fetch_one(&mut *db)
    .await?;
    if invalid_locations {
        return Ok(false);
    }
    if !inputs.primary_url {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.memory_items node WHERE node.primary_url IS NOT NULL
          AND NOT EXISTS (SELECT FROM public.memory_urls WHERE memory_node_id=node.id AND url=node.primary_url))",
    )
    .fetch_one(db)
    .await?)
}

#[cfg(test)]
mod tests;
