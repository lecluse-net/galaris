//! Preserve agent history and retire obsolete runtime authority during convergence.

use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    ddl::Kind,
    module_actions::{Contraction, ModuleAction, ModuleReconciler, Operation, Phase},
};

pub(super) static RETIRE_ASSIGNMENTS: ModuleReconciler = ModuleReconciler {
    key: "app.harnesses.retire_managed_assignments",
    depends_on: &[],
    required: true,
    apply: |db| Box::pin(retire_assignments(db)),
};

async fn retire_assignments(db: &mut PgConnection) -> Result<(), DbAdminError> {
    for statement in include_str!("retirement.sql").split_terminator(';').map(str::trim) {
        if !statement.is_empty() {
            sqlx::query(statement).execute(&mut *db).await?;
        }
    }
    Ok(())
}

// The old bridge's settings and session mappings are kept outside the public
// application schema. Nothing in either runtime reads the archive.
pub(super) static ARCHIVE_HERMES: ModuleAction = ModuleAction {
    key: "app.harnesses.archive_hermes",
    phase: Phase::AfterExpand,
    checksum: "copy-legacy-rows-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: HERMES_CONTRACTIONS,
    requires_schema: &[],
    predicate: |delta| {
        delta.table_removed("hermes_agent_configs") || delta.table_removed("hermes_session_bindings")
    },
    apply: |db, _| Box::pin(archive_tables(db)),
    postcondition: |db, _| verify_archive(db),
};

const CONFIGS: &str = "hermes_agent_configs";
const BINDINGS: &str = "hermes_session_bindings";
const ARCHIVE_TABLES: &[&str] = &[CONFIGS, BINDINGS];
const HERMES_CONTRACTIONS: &[Contraction] = &[
    Contraction::Table { table: CONFIGS },
    Contraction::Table { table: BINDINGS },
    retired_object(CONFIGS, Kind::PrimaryConstraint, "hermes_agent_configs_pkey"),
    retired_object(CONFIGS, Kind::RefConstraint, "hermes_agent_configs_agent_id_fkey"),
    retired_object(BINDINGS, Kind::PrimaryConstraint, "hermes_session_bindings_pkey"),
    retired_object(BINDINGS, Kind::RefConstraint, "hermes_session_bindings_agent_id_fkey"),
    retired_object(BINDINGS, Kind::UniqueConstraint, "uq_hermes_session_binding_scope"),
    retired_object(BINDINGS, Kind::Index, "ix_hermes_session_bindings_agent_id"),
    retired_object(BINDINGS, Kind::Index, "ix_hermes_session_bindings_id"),
    retired_object(BINDINGS, Kind::Sequence, "hermes_session_bindings_id_seq"),
];

const fn retired_object(table: &'static str, kind: Kind, name: &'static str) -> Contraction {
    Contraction::Object { table, kind, name }
}

async fn table_exists(db: &mut PgConnection, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(db)
        .await
}

async fn archive_tables(db: &mut PgConnection) -> Result<(), DbAdminError> {
    sqlx::query("CREATE SCHEMA IF NOT EXISTS galaris_retired_harnesses")
        .execute(&mut *db)
        .await?;
    for table in ARCHIVE_TABLES {
        if table_exists(db, &format!("public.{table}")).await? {
            // Fixed identifiers and a single transaction. A mismatch blocks the
            // contraction instead of overwriting an existing archive.
            sqlx::query(&format!(
                "CREATE TABLE IF NOT EXISTS galaris_retired_harnesses.{table} AS TABLE public.{table}"
            ))
            .execute(&mut *db)
            .await?;
        }
    }
    Ok(())
}

fn verify_archive(db: &mut PgConnection) -> Operation<'_, bool> {
    Box::pin(async move {
        for table in ARCHIVE_TABLES {
            if !table_exists(db, &format!("public.{table}")).await? {
                continue;
            }
            if !table_exists(db, &format!("galaris_retired_harnesses.{table}")).await? {
                return Ok(false);
            }
            let matches: bool = sqlx::query_scalar(&format!(
                "SELECT NOT EXISTS (
                     (TABLE public.{table} EXCEPT ALL TABLE galaris_retired_harnesses.{table})
                     UNION ALL
                     (TABLE galaris_retired_harnesses.{table} EXCEPT ALL TABLE public.{table})
                 )"
            ))
            .fetch_one(&mut *db)
            .await?;
            if !matches {
                return Ok(false);
            }
        }
        Ok(true)
    })
}
