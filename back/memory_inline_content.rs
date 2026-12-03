//! Copy legacy native text into current rows and retain verified backup evidence.

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_storage::legacy_read::read_native_text;
use sha2::{Digest, Sha256};

const GROUP: &str = "app.memory.inline_text";
const KEY: &str = "app.memory.inline_text_contents";
const ARCHIVE: &str = "galaris_migration.memory_text_contents";
const TABLES: &[&str] = &["memory_items", "documents", "memory_revisions", "document_revisions", "memory_summary_revisions"];

struct InlineText;

impl NativeAction for InlineText {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY,
            phase: "after_expand",
            checksum: "row-owned-text-with-immutable-backup-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &["memory_items.content", "documents.content", "memory_revisions.content",
                "document_revisions.content"],
            when_any: &[
                Trigger::TableAdded("memory_items"), Trigger::ColumnAdded("memory_items.content"),
                Trigger::TableAdded("documents"), Trigger::ColumnAdded("documents.content"),
                Trigger::TableAdded("memory_revisions"), Trigger::ColumnAdded("memory_revisions.content"),
                Trigger::TableAdded("document_revisions"), Trigger::ColumnAdded("document_revisions.content"),
                Trigger::TableAdded("memory_summary_revisions"), Trigger::ColumnAdded("memory_summary_revisions.content"),
            ],
        }
    }

    fn can_resume_on_current_schema(&self) -> bool {
        // The transfer does not depend on a retired column or remove its source files.
        true
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        if !exists(tx, database, ARCHIVE).await? {
            return Ok(false);
        }
        // The text archive outlives the source relations. Verify its retained
        // bytes even when a historical source has already been contracted.
        let archive_valid = query_scalar::<_, bool>(
            "SELECT NOT EXISTS (
                SELECT 1 FROM galaris_migration.memory_text_contents
                WHERE sha256 <> encode(sha256(convert_to(content, 'UTF8')), 'hex')
                   OR size_bytes <> octet_length(content)
            )",
        ).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify the immutable native text archive", &error))?;
        if !archive_valid {
            return Ok(false);
        }
        for &table in TABLES {
            if !in_scope(tx, database, table).await? {
                continue;
            }
            let pending = format!(
                "SELECT EXISTS(SELECT 1 FROM public.{table} AS target WHERE {} AND target.content IS NULL)",
                native_text(table),
            );
            if query_scalar::<_, bool>(&pending).persistent(false).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify inline native text coverage", &error))?
            {
                return Ok(false);
            }
            let integrity = format!(
                "SELECT NOT EXISTS (
                    SELECT 1 FROM {ARCHIVE} backup
                    LEFT JOIN public.{table} target ON target.id = backup.row_key
                    WHERE backup.table_name = $1
                      AND target.id IS NOT NULL AND target.resource_id = backup.resource_ref {}
                      AND (target.content IS NULL OR convert_to(target.content, 'UTF8') <> convert_to(backup.content, 'UTF8'))
                )",
                not_contact(table),
            );
            if !query_scalar::<_, bool>(&integrity).bind(table).persistent(false).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify native text against its retained backup", &error))?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        query("CREATE SCHEMA IF NOT EXISTS galaris_migration").execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "prepare the native text archive schema", &error))?;
        query(
            "CREATE TABLE IF NOT EXISTS galaris_migration.memory_text_contents (
                table_name text NOT NULL, row_key uuid NOT NULL, resource_ref text NOT NULL,
                content text NOT NULL, sha256 text NOT NULL, size_bytes bigint NOT NULL,
                created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (table_name, row_key)
            )",
        ).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "prepare the immutable native text archive", &error))?;
        for &table in TABLES {
            if !in_scope(tx, database, table).await? {
                continue;
            }
            transfer_table(tx, database, table).await?;
        }
        if !self.satisfied(tx, database).await? {
            return Err("Native text migration verification failed; migration sources were preserved".into());
        }
        Ok(())
    }
}

fn not_contact(table: &str) -> &'static str {
    match table {
        "memory_items" => " AND NOT EXISTS (SELECT 1 FROM public.memory_items contact
            WHERE contact.id = target.id AND contact.source_managed AND contact.managed_source_kind = 'messenger_contact')",
        "memory_revisions" => " AND NOT EXISTS (SELECT 1 FROM public.memory_items contact
            WHERE contact.id = target.item_id AND contact.source_managed AND contact.managed_source_kind = 'messenger_contact')",
        _ => "",
    }
}

fn native_text(table: &str) -> String {
    let types = if table == "memory_summary_revisions" { "" } else { " AND target.content_type IN ('text','json')" };
    format!(
        "target.provider_code = 'native' AND target.resource_id NOT IN ('forgotten','merged'){types}{}",
        not_contact(table),
    )
}

async fn exists(tx: &mut Transaction<'_, Postgres>, database: &Settings, relation: &str) -> Result<bool, String> {
    query_scalar("SELECT pg_catalog.to_regclass($1) IS NOT NULL")
        .bind(relation).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect native text migration relations", &error))
}

async fn in_scope(tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str) -> Result<bool, String> {
    // Current versions no longer define historical Memory summaries.
    if table != "memory_summary_revisions" { return Ok(true); }
    exists(tx, database, "public.memory_summary_revisions").await
}

async fn transfer_table(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str,
) -> Result<(), String> {
    let scan = format!(
        "SELECT target.id::text, target.resource_id, target.content_hash FROM public.{table} target
         WHERE {} AND target.content IS NULL ORDER BY target.id LIMIT 100 FOR UPDATE OF target",
        native_text(table),
    );
    let publish = format!(
        "UPDATE public.{table} SET content = $1 WHERE id = $2::text::uuid AND resource_id = $3 AND content IS NULL",
    );
    loop {
        let rows = query(&scan).persistent(false).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock a page of legacy native text", &error))?;
        if rows.is_empty() { return Ok(()); }
        for row in rows {
            let decode = |error| sql_diagnostic(database, "read the identity of legacy native text", &error);
            let id: &str = row.try_get(0).map_err(decode)?;
            let reference: String = row.try_get(1).map_err(decode)?;
            let expected: Option<&str> = row.try_get(2).map_err(decode)?;
            let content = if reference.is_empty() {
                String::new()
            } else {
                let pointer = reference.clone();
                tokio::task::spawn_blocking(move || read_native_text(&pointer)).await
                    .map_err(|_| "Read of legacy native text did not finish; migration sources were preserved")?
                    .map_err(|error| format!("{error}; migration sources were preserved"))?
            };
            let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
            if expected.is_some_and(|hash| !hash.is_empty() && hash != digest) {
                return Err("Native text checksum mismatch; migration sources were preserved".into());
            }
            let size = i64::try_from(content.len()).map_err(|_| "Native text size cannot be represented")?;
            query(
                "INSERT INTO galaris_migration.memory_text_contents(table_name,row_key,resource_ref,content,sha256,size_bytes)
                 VALUES ($1,$2::text::uuid,$3,$4,$5,$6) ON CONFLICT(table_name,row_key) DO NOTHING",
            ).bind(table).bind(id).bind(&reference).bind(&content).bind(&digest).bind(size)
                .execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "write the immutable native text archive", &error))?;
            let matches: bool = query_scalar(
                "SELECT resource_ref = $3 AND sha256 = $5 AND size_bytes = $6
                        AND convert_to(content, 'UTF8') = convert_to($4::text, 'UTF8')
                 FROM galaris_migration.memory_text_contents WHERE table_name = $1 AND row_key = $2::text::uuid",
            ).bind(table).bind(id).bind(&reference).bind(&content).bind(&digest).bind(size)
                .fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "compare the immutable native text archive", &error))?;
            if !matches {
                return Err("Native text differs from its migration backup; migration sources were preserved".into());
            }
            let written = query(&publish).persistent(false).bind(&content).bind(id).bind(&reference)
                .execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "publish inline native text to its owner", &error))?;
            if written.rows_affected() != 1 {
                return Err("Owner changed during the native text migration; migration sources were preserved".into());
            }
        }
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register(GROUP, InlineText)
}
