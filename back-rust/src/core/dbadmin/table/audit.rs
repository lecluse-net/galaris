use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{DbAdminError, Row, RowFormat, Table, validate_column};
use crate::core::dbadmin::driver::postgresql::next_legacy_sequence_value;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WriteMetadata {
    audit: Option<Audit>,
    import: Option<Import>,
    legacy_sequence: Option<LegacySequence>,
    pub(super) transformers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Audit {
    actor: Actor,
    #[serde(default)]
    columns: AuditColumns,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Actor {
    Integer(i64),
    Uuid(Uuid),
}

impl Actor {
    fn value(&self) -> Value {
        match self {
            Self::Integer(id) => Value::from(*id),
            Self::Uuid(id) => Value::String(id.to_string()),
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AuditColumns {
    created_at: Option<String>,
    created_by: Option<String>,
    updated_at: Option<String>,
    updated_by: Option<String>,
}

impl Default for AuditColumns {
    fn default() -> Self {
        Self {
            created_at: Some("histo_creation".into()),
            created_by: Some("histo_createur_id".into()),
            updated_at: Some("histo_modification".into()),
            updated_by: Some("histo_modificateur_id".into()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    id: i64,
    #[serde(default = "source_column")]
    column: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySequence {
    #[serde(default = "identifier_column")]
    column: String,
}

fn identifier_column() -> String {
    "id".into()
}

fn source_column() -> String {
    "source_id".into()
}

enum Stamp {
    Time,
    Value(Value),
    Source(i64),
}

impl WriteMetadata {
    pub(super) async fn prepare_insert(
        &self,
        connection: &mut PgConnection,
        table: &Table<'_>,
        format: &RowFormat,
        row: &mut Row,
    ) -> Result<(), DbAdminError> {
        self.allocate_legacy_identifier(connection, table, format, row)
            .await?;
        self.apply(connection, format, row, true).await
    }

    async fn allocate_legacy_identifier(
        &self,
        connection: &mut PgConnection,
        table: &Table<'_>,
        format: &RowFormat,
        row: &mut Row,
    ) -> Result<(), DbAdminError> {
        let Some(sequence) = &self.legacy_sequence else {
            return Ok(());
        };
        let column = format.column(&sequence.column).ok_or_else(|| {
            DbAdminError::Plan(format!("Unknown PostgreSQL column {}", sequence.column))
        })?;
        if column.has_default || row.get(&column.name).is_some_and(|value| !value.is_null()) {
            return Ok(());
        }
        let id = next_legacy_sequence_value(connection, table.schema, table.name, &column.name)
            .await?
            .ok_or(DbAdminError::Message(
                "No dedicated legacy sequence for the configured PostgreSQL identifier",
            ))?;
        row.insert(column.name.clone(), Value::from(id));
        Ok(())
    }

    pub(super) async fn apply(
        &self,
        connection: &mut PgConnection,
        format: &RowFormat,
        row: &mut Row,
        inserting: bool,
    ) -> Result<(), DbAdminError> {
        let mut fields = Vec::new();
        if let Some(audit) = &self.audit {
            let columns = &audit.columns;
            if inserting {
                fields.extend([
                    (columns.created_at.as_deref(), Stamp::Time),
                    (
                        columns.created_by.as_deref(),
                        Stamp::Value(audit.actor.value()),
                    ),
                ]);
            }
            fields.extend([
                (columns.updated_at.as_deref(), Stamp::Time),
                (
                    columns.updated_by.as_deref(),
                    Stamp::Value(audit.actor.value()),
                ),
            ]);
        }
        if inserting
            && let Some(import) = &self.import
            && import.id != 0
        {
            fields.push((Some(&import.column), Stamp::Source(import.id)));
        }

        let mut names = BTreeSet::new();
        let mut pending = Vec::new();
        for (name, stamp) in fields {
            let Some(name) = name else { continue };
            if !names.insert(name) {
                return Err(DbAdminError::Plan(format!(
                    "Table write metadata assigns PostgreSQL column {name} more than once"
                )));
            }
            validate_column(format, name, true)?;
            // Audit fields preserve explicit nulls. The legacy import source
            // fills them, treating a null source as unattributed.
            if row
                .get(name)
                .is_none_or(|value| matches!(stamp, Stamp::Source(_)) && value.is_null())
            {
                pending.push((name, stamp));
            }
        }

        let mut now: Option<String> = None;
        for (column, stamp) in pending {
            let value = match stamp {
                Stamp::Time => {
                    if let Some(timestamp) = &now {
                        Value::String(timestamp.clone())
                    } else {
                        let timestamp: String =
                            sqlx::query_scalar("SELECT transaction_timestamp()::text")
                                .fetch_one(&mut *connection)
                                .await?;
                        now = Some(timestamp.clone());
                        Value::String(timestamp)
                    }
                }
                Stamp::Value(value) => value,
                Stamp::Source(id) => Value::from(id),
            };
            row.insert(column.to_owned(), value);
        }
        Ok(())
    }
}
