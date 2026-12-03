//! Capture legacy Dataset sources without writing to their live tables.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

use crate::dbadmin::relation_exists;

const SOURCES: &[&str] = &[
    "datasets", "dataset_revisions", "dataset_tags", "dataset_tag_assignments", "dataset_appearances",
    "dataset_attachments", "dataset_app_consents", "dataset_write_budgets", "dataset_aliases",
];
pub(crate) const PLACEMENTS: &[&str] = &[
    "document_tag_assignments", "document_nesting", "document_icons", "document_list_positions",
];
const ARCHIVE: &str = "galaris_migration.typed_document_sources";
const ROLE_ARCHIVE: &str = "galaris_migration.typed_document_roles";
pub(crate) const TRANSFERS: &str = "galaris_migration.typed_document_transfers";
pub(crate) const TRIGGERS: &[Trigger] = &[
    Trigger::TableAdded("documents"), Trigger::ColumnAdded("documents.storage_kind"),
];

pub(crate) struct TypedSources;
pub(crate) struct TypedRoleCapabilities;

impl NativeAction for TypedSources {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.typed_sources",
            phase: "before_expand",
            checksum: "archive-dataset-sources-before-schema-expansion-v2",
            compatible_checksums: &["preserve-and-verify-dataset-content-history-acls-v1"],
            required: true,
            requires_schema: &[],
            when_any: TRIGGERS,
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        if !relation_exists(tx, database, TRANSFERS).await? {
            return Ok(false);
        }
        let damaged = query_scalar::<_, bool>(&format!(
            "SELECT EXISTS(SELECT 1 FROM {ARCHIVE}
             WHERE digest<>encode(sha256(convert_to(snapshot::text,'UTF8')),'hex'))",
        )).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify typed Document archive digests", &error))?;
        if damaged {
            return Ok(false);
        }
        // Expansion can add columns to live sources. Check historical digests
        // and coverage without rewriting the original snapshots on retries.
        for &table in SOURCES {
            if !relation_exists(tx, database, &format!("public.{table}")).await? {
                continue;
            }
            let missing = query_scalar::<_, bool>(&format!(
                "SELECT EXISTS(SELECT 1 FROM public.{table} s
                 WHERE NOT EXISTS(SELECT 1 FROM {ARCHIVE} a WHERE a.source=$1 AND a.identity=s.id))",
            )).bind(table).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify typed Document source coverage", &error))?;
            if missing {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        for statement in [
            "CREATE SCHEMA IF NOT EXISTS galaris_migration",
            "CREATE TABLE IF NOT EXISTS galaris_migration.typed_document_sources (
                source text NOT NULL, identity uuid NOT NULL, snapshot jsonb NOT NULL,
                digest text NOT NULL, PRIMARY KEY(source,identity)
             )",
            "CREATE TABLE IF NOT EXISTS galaris_migration.typed_document_transfers (
                identity uuid PRIMARY KEY, finalized boolean NOT NULL DEFAULT false
             )",
            "CREATE TABLE IF NOT EXISTS galaris_migration.typed_document_state (
                singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton), classified boolean NOT NULL DEFAULT false
             )",
            "INSERT INTO galaris_migration.typed_document_state(singleton) VALUES(true) ON CONFLICT DO NOTHING",
            "CREATE TABLE IF NOT EXISTS galaris_migration.typed_document_roles (
                role_id integer NOT NULL, code text NOT NULL, applied boolean NOT NULL DEFAULT false,
                PRIMARY KEY(role_id,code)
             )",
        ] {
            query(statement).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "initialize typed Document archive", &error))?;
        }
        if relation_exists(tx, database, "public.role_privileges").await? {
            query(
                "INSERT INTO galaris_migration.typed_document_roles(role_id,code)
                 SELECT rp.role_id,CASE p.code WHEN 'DATASET_READ' THEN 'DOCUMENT_ACCESS'
                     WHEN 'DATASET_EDIT' THEN 'DOCUMENT_EDIT' ELSE 'DOCUMENT_ADMIN' END
                 FROM public.role_privileges rp JOIN public.privileges p ON p.id=rp.privilege_id
                 WHERE p.code IN ('DATASET_READ','DATASET_EDIT','DATASET_ADMIN') ON CONFLICT DO NOTHING",
            ).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "archive legacy Dataset role capabilities", &error))?;
        }
        if !relation_exists(tx, database, "public.datasets").await?
            || !relation_exists(tx, database, "public.documents").await?
        {
            return Ok(());
        }
        // Keep the lock order and scope shared with the compatibility path. No
        // destination column is used before Atlas gives it to that destination.
        for &table in SOURCES.iter().chain(PLACEMENTS).chain(&[
            "documents", "document_revisions", "share_configs", "share_grants",
        ]) {
            if relation_exists(tx, database, &format!("public.{table}")).await? {
                query(&format!("LOCK TABLE public.{table} IN SHARE MODE")).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "lock typed Document source relations", &error))?;
            }
        }
        for &table in SOURCES {
            if relation_exists(tx, database, &format!("public.{table}")).await? {
                copy(tx, database, table, "").await?;
            }
        }
        let shared_identity = [
            ("documents", " WHERE id IN (SELECT id FROM public.datasets)"),
            ("document_revisions", " WHERE document_id IN (SELECT id FROM public.datasets)"),
        ].into_iter().chain(PLACEMENTS.iter().map(|&table| {
            (table, " WHERE document_id IN (SELECT id FROM public.datasets)")
        }));
        for (table, filter) in shared_identity {
            copy(tx, database, table, filter).await?;
        }
        Ok(())
    }
}

impl NativeAction for TypedRoleCapabilities {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.typed_role_capabilities",
            phase: "after_dataset",
            checksum: "dataset-roles-retain-equivalent-document-capabilities-v1",
            compatible_checksums: &[],
            required: true,
            requires_schema: &[],
            when_any: TRIGGERS,
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        if !relation_exists(tx, database, ROLE_ARCHIVE).await? {
            return Ok(false);
        }
        // The archive records a one-time import, not an ongoing entitlement.
        // Looking for live grants here would revive an explicitly revoked one.
        query_scalar("SELECT NOT EXISTS(SELECT 1 FROM galaris_migration.typed_document_roles WHERE NOT applied)")
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify imported typed Document role capabilities", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        // IDs and codes come from the authoritative catalogue set up by the
        // privilege dataset. Never create missing privileges here, or find
        // a replacement role by display name/code after its ID was deleted.
        query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT old.role_id,p.id FROM galaris_migration.typed_document_roles old
             JOIN public.roles r ON r.id=old.role_id JOIN public.privileges p ON p.code=old.code
             WHERE NOT old.applied ON CONFLICT DO NOTHING",
        ).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "restore archived typed Document role capabilities", &error))?;
        let missing: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM galaris_migration.typed_document_roles old
             JOIN public.roles r ON r.id=old.role_id LEFT JOIN public.privileges p ON p.code=old.code
             WHERE p.id IS NULL AND NOT old.applied)",
        ).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify canonical Document privileges for role import", &error))?;
        if missing {
            return Err("Common Document privileges have not been initialized".into());
        }
        query("UPDATE galaris_migration.typed_document_roles SET applied=true WHERE NOT applied")
            .execute(&mut **tx).await.map(|_| ())
            .map_err(|error| sql_diagnostic(database, "record imported typed Document role capabilities", &error))
    }
}

async fn copy(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str, filter: &str,
) -> Result<(), String> {
    // Both identifier and filter come only from the closed historical source
    // catalogue above. Snapshot and checksum must match the Python archive.
    query(&format!(
        "INSERT INTO {ARCHIVE} SELECT $1,id,to_jsonb(r),encode(sha256(convert_to(to_jsonb(r)::text,'UTF8')),'hex')
         FROM public.{table} r{filter} ON CONFLICT DO NOTHING",
    )).bind(table).execute(&mut **tx).await.map(|_| ())
        .map_err(|error| sql_diagnostic(database, "capture typed Document source rows", &error))
}
