//! Adopt the Process document constraint spelling at the canonical DbAdmin phase.

use galaris_database::{Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::native_action::{
    ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic,
};

use crate::legacy_document_format::{rename_bpmn, rename_snapshot};

struct Relation {
    table: &'static str,
    column: &'static str,
    identity: &'static str,
    snapshot: bool,
}

const RELATIONS: [Relation; 3] = [
    Relation {
        table: "process_definitions",
        column: "bpmn_xml",
        identity: "integer",
        snapshot: false,
    },
    Relation {
        table: "process_definition_revisions",
        column: "bpmn_xml",
        identity: "uuid",
        snapshot: false,
    },
    Relation {
        table: "process_runs",
        column: "launch_snapshot",
        identity: "uuid",
        snapshot: true,
    },
];

async fn migrate(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    write: bool,
) -> Result<bool, String> {
    // Closed identifiers and a bounded keyset scan leave transaction size and
    // update order compatible with the legacy action, including archived rows.
    for relation in RELATIONS {
        let Relation {
            table,
            column,
            identity,
            snapshot,
        } = relation;
        let lock = if write { " FOR UPDATE" } else { "" };
        let value_type = if snapshot { "::text::jsonb" } else { "" };
        let select = format!("SELECT id::text AS identity, {column}::text AS value FROM public.{table}
            WHERE id::text > $1 AND {column}::text LIKE '%document_type%' ORDER BY id::text LIMIT 100{lock}");
        let update = format!(
            "UPDATE public.{table} SET {column} = $2{value_type} WHERE id = $1::text::{identity}"
        );
        let mut cursor = String::new();
        loop {
            let rows = query(&select)
                .bind(&cursor)
                .fetch_all(&mut **tx)
                .await
                .map_err(|error| {
                    sql_diagnostic(database, "read Process document format constraints", &error)
                })?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                let (id, value): (String, &str) = row
                    .try_get("identity")
                    .and_then(|id| Ok((id, row.try_get("value")?)))
                    .map_err(|error| {
                        sql_diagnostic(database, "decode Process document format row", &error)
                    })?;
                let renamed = if snapshot {
                    rename_snapshot(value)
                } else {
                    rename_bpmn(value)
                }
                .map_err(|message| format!("{table}.{column}: {message}"))?;
                if let Some(renamed) = renamed {
                    if !write {
                        return Ok(false);
                    }
                    query(&update)
                        .bind(&id)
                        .bind(renamed)
                        .execute(&mut **tx)
                        .await
                        .map_err(|error| {
                            sql_diagnostic(
                                database,
                                "write Process document format constraints",
                                &error,
                            )
                        })?;
                }
                cursor = id;
            }
        }
    }
    Ok(true)
}

struct FormatConstraints;

impl NativeAction for FormatConstraints {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.process.document_format_constraints",
            phase: "after_dataset",
            checksum: "rename-only-document-format-constraints-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "process_definitions.bpmn_xml",
                "process_definition_revisions.bpmn_xml",
                "process_runs.launch_snapshot",
            ],
            when_any: &[
                Trigger::ColumnRemoved("documents.document_type"),
                Trigger::TableAdded("documents"),
            ],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        migrate(tx, database, false).await
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        migrate(tx, database, true).await.map(drop)
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.process.formats", FormatConstraints)
}
