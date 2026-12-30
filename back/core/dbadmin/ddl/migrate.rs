use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::{Ddl, Kind, Object, cast, foreign, qualified, search_path, transform};
use crate::core::dbadmin::DbAdminError;

mod manual;
pub use manual::{TestPhase, test_phase};

pub(super) const AFTER_ACCESS_ORDER: u8 = 103;
pub(super) const AFTER_DATASET_ORDER: u8 = AFTER_ACCESS_ORDER + 1;
pub(super) const CLEANUP_ORDER: u8 = AFTER_DATASET_ORDER + 1;
pub(super) const SNAPSHOT_SETTING: &str = "galaris.dbadmin_migration_snapshots";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Migration {
    pub name: String,
    pub schema: String,
    when: Condition,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) snapshots: Vec<TableSnapshot>,
    #[serde(default)]
    pub before: Vec<String>,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) after_dataset: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) after_dataset_when: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TableSnapshot {
    table: String,
    pub(super) name: String,
}

impl TableSnapshot {
    pub(super) fn source(&self, schema: &str) -> String {
        qualified(schema, &self.table)
    }

    pub(super) fn create(&self, schema: &str) -> String {
        let destination = qualified("pg_temp", &self.name);
        let source = self.source(schema);
        format!("CREATE TEMP TABLE {destination} ON COMMIT DROP AS SELECT * FROM {source}")
    }

    pub(super) fn drop(&self) -> String {
        let destination = qualified("pg_temp", &self.name);
        format!("DROP TABLE IF EXISTS {destination} RESTRICT")
    }
}

#[derive(Debug, Serialize)]
pub(super) struct Inspection {
    name: String,
    schema: String,
    applicable: bool,
    before_statements: usize,
    after_statements: usize,
    #[serde(skip_serializing_if = "is_zero")]
    after_dataset_statements: usize,
    snapshots: Vec<String>,
    pub(super) rehearsed: bool,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", tag = "change", deny_unknown_fields)]
enum Condition {
    ChangeSchemaAccess,
    ChangeRelationAccess {
        name: String,
    },
    ChangeRoutineAccess {
        object: ObjectSelector,
    },
    ChangeTypeAccess {
        object: ObjectSelector,
    },
    AddTable {
        table: String,
    },
    RemoveTable {
        table: String,
    },
    ChangePersistence {
        table: String,
    },
    AddColumn {
        table: String,
        column: String,
    },
    RemoveColumn {
        table: String,
        column: String,
    },
    ChangeColumn {
        table: String,
        column: String,
    },
    AddObject {
        object: ObjectSelector,
    },
    RemoveObject {
        object: ObjectSelector,
    },
    ChangeObject {
        object: ObjectSelector,
    },
    ChangeOperator {
        identity: String,
    },
    ChangeOperatorClass {
        name: String,
        method: String,
    },
    ChangeOperatorFamily {
        name: String,
        method: String,
    },
    AddEnum {
        name: String,
    },
    RemoveEnum {
        name: String,
    },
    ChangeEnum {
        name: String,
    },
    ChangeEnumAccess {
        name: String,
    },
    ChangeForeignDataWrapperAccess {
        name: String,
    },
    ChangeForeignServerAccess {
        name: String,
    },
    AddPublication {
        name: String,
    },
    RemovePublication {
        name: String,
    },
    ChangePublication {
        name: String,
    },
    Exists {
        snapshot: Snapshot,
        subject: Presence,
    },
    Not {
        condition: Box<Condition>,
    },
    All {
        conditions: Vec<Condition>,
    },
    Any {
        conditions: Vec<Condition>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Snapshot {
    /// The live catalogue in the migration's filtered scope.
    Before,
    /// The requested DDL in the same scope, evaluated before any SQL hook runs.
    After,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind", deny_unknown_fields)]
enum Presence {
    Schema,
    Table { name: String },
    Column { table: String, name: String },
    Object { object: ObjectSelector },
    Enum { name: String },
    ForeignDataWrapper { name: String },
    ForeignServer { name: String },
    UserMapping { identity: foreign::MappingIdentity },
    Cast { identity: cast::Identity },
    Transform { identity: transform::Identity },
    AccessMethod { name: String },
    Language { name: String },
    Operator { identity: String },
    Publication { name: String },
    Subscription { name: String },
    EventTrigger { name: String },
    OperatorClass { name: String, method: String },
    OperatorFamily { name: String, method: String },
}

impl Presence {
    fn in_snapshot(&self, schema: &str, ddl: &Ddl) -> bool {
        let contents = ddl.schemas.get(schema);
        match self {
            Self::Schema => contents.is_some(),
            Self::Table { name } => contents.is_some_and(|schema| schema.tables.contains_key(name)),
            Self::Column { table, name } => contents
                .and_then(|schema| schema.tables.get(table))
                .is_some_and(|table| table.columns.iter().any(|column| column.name == *name)),
            Self::Object { object } => contents.is_some_and(|schema| {
                schema
                    .objects
                    .values()
                    .any(|candidate| object.matches(candidate))
            }),
            Self::Enum { name } => contents.is_some_and(|schema| schema.enums.contains_key(name)),
            Self::ForeignDataWrapper { name } => ddl.foreign_data.wrappers.contains_key(name),
            Self::ForeignServer { name } => ddl.foreign_data.servers.contains_key(name),
            Self::UserMapping { identity } => ddl
                .foreign_data
                .mappings
                .iter()
                .any(|mapping| mapping.identity == *identity),
            Self::Cast { identity } => ddl.casts.contains_key(&identity.key()),
            Self::Transform { identity } => ddl.transforms.contains_key(&identity.key()),
            Self::AccessMethod { name } => ddl.access_methods.contains_key(name),
            Self::Language { name } => ddl.languages.contains_key(name),
            Self::Operator { identity } => {
                contents.is_some_and(|schema| schema.operators.contains_key(identity))
            }
            Self::Publication { name } => ddl.publications.contains_key(name),
            Self::Subscription { name } => ddl.subscriptions.contains_key(name),
            Self::EventTrigger { name } => ddl.event_triggers.contains_key(name),
            Self::OperatorClass { name, method } => contents.is_some_and(|schema| {
                schema
                    .operator_classes
                    .contains_key(&super::operator_class::key(name, method))
            }),
            Self::OperatorFamily { name, method } => contents.is_some_and(|schema| {
                schema
                    .operator_families
                    .contains_key(&super::operator_class::key(name, method))
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ObjectSelector {
    kind: Kind,
    name: String,
    parent: Option<String>,
    identity_arguments: Option<String>,
}

impl ObjectSelector {
    fn matches(&self, object: &Object) -> bool {
        self.kind == object.kind
            && self.name == object.name
            && self
                .parent
                .as_ref()
                .is_none_or(|value| object.parent.as_ref() == Some(value))
            && self
                .identity_arguments
                .as_ref()
                .is_none_or(|value| object.identity_arguments.as_ref() == Some(value))
    }
}

impl Migration {
    pub(super) fn inspection(&self, applicable: bool) -> Inspection {
        Inspection {
            name: self.name.clone(),
            schema: self.schema.clone(),
            applicable,
            before_statements: self.before.len(),
            after_statements: self.after.len(),
            after_dataset_statements: self.after_dataset.len(),
            snapshots: self
                .snapshots
                .iter()
                .map(|snapshot| snapshot.name.clone())
                .collect(),
            rehearsed: false,
        }
    }

    pub fn after_order(&self) -> u8 {
        if self.when.uses_access() {
            AFTER_ACCESS_ORDER
        } else {
            89
        }
    }

    pub fn applies(&self, before: &Ddl, after: &Ddl) -> Result<bool, DbAdminError> {
        if self.name.is_empty()
            || !after.schemas.contains_key(&self.schema)
                && !before.schemas.contains_key(&self.schema)
        {
            return Err(DbAdminError::Message(
                "A migration needs a name and a managed schema",
            ));
        }
        Ok(self.when.matches(&self.schema, before, after))
    }

    pub fn validate_statements(&self) -> Result<(), DbAdminError> {
        if self.after_dataset_when.as_ref().is_some_and(|sql| {
            self.after_dataset.is_empty()
                || !sql
                    .split_whitespace()
                    .next()
                    .is_some_and(|command| command.eq_ignore_ascii_case("SELECT"))
        }) {
            return Err(DbAdminError::Plan(format!(
                "Migration {} after_dataset_when requires after_dataset hooks and a scalar SELECT",
                self.name,
            )));
        }
        self.validate_snapshot_identifiers()?;
        for statement in self
            .before
            .iter()
            .chain(&self.after)
            .chain(&self.after_dataset)
        {
            validate_hook(statement)?;
        }
        Ok(())
    }

    fn validate_snapshot_identifiers(&self) -> Result<(), DbAdminError> {
        let mut names = BTreeSet::new();
        for snapshot in &self.snapshots {
            if snapshot.name.is_empty()
                || snapshot.name.contains('\0')
                || snapshot.table.is_empty()
                || snapshot.table.contains('\0')
                || !names.insert(&snapshot.name)
            {
                return Err(DbAdminError::Message(
                    "Migration snapshots require a source table and distinct nonempty names",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn validate_snapshot_scope(&self, live: &Ddl) -> Result<(), DbAdminError> {
        for snapshot in &self.snapshots {
            if !live
                .schemas
                .get(&self.schema)
                .and_then(|schema| schema.tables.get(&snapshot.table))
                .is_some_and(|table| table.foreign.is_none())
            {
                return Err(DbAdminError::Plan(format!(
                    "Migration {} snapshot source {} is outside the live local table scope",
                    self.name,
                    qualified(&self.schema, &snapshot.table),
                )));
            }
        }
        Ok(())
    }
}

fn validate_hook(statement: &str) -> Result<(), DbAdminError> {
    let first = statement
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(
        first.as_str(),
        "ALTER"
            | "CALL"
            | "COMMENT"
            | "CREATE"
            | "DELETE"
            | "DO"
            | "DROP"
            | "INSERT"
            | "MERGE"
            | "SELECT"
            | "TRUNCATE"
            | "UPDATE"
            | "WITH"
    ) {
        Ok(())
    } else {
        Err(DbAdminError::Message(
            "Migration hooks require a SQL statement beginning with a supported command",
        ))
    }
}

pub(super) async fn validate_snapshot_lengths<'a>(
    connection: &mut PgConnection,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<(), DbAdminError> {
    let mut names = names.into_iter().peekable();
    if names.peek().is_some() {
        let max: i32 = sqlx::query_scalar("SELECT current_setting('max_identifier_length')::integer")
            .fetch_one(connection)
            .await?;
        if names.any(|name| name.len() > max as usize) {
            return Err(DbAdminError::Message(
                "A migration snapshot name exceeds PostgreSQL's identifier limit",
            ));
        }
    }
    Ok(())
}

pub(super) async fn after_dataset_applies(
    connection: &mut PgConnection,
    schema: &str,
    name: &str,
    query: &str,
) -> Result<bool, DbAdminError> {
    search_path(connection, schema).await?;
    let statement = format!("SELECT (\n{query}\n)");
    let applies = sqlx::query_scalar::<_, Option<bool>>(sqlx::AssertSqlSafe(statement.as_str()))
        .fetch_one(connection)
        .await
        .map_err(|error| {
            DbAdminError::Plan(format!(
                "Migration {schema}.{name} after_dataset_when failed: {}",
                DbAdminError::from(error),
            ))
        })?;
    applies.ok_or_else(|| {
        DbAdminError::Plan(format!(
            "Migration {schema}.{name} after_dataset_when requires one non-null boolean",
        ))
    })
}

impl Condition {
    fn uses_access(&self) -> bool {
        match self {
            Self::ChangeSchemaAccess
            | Self::ChangeRelationAccess { .. }
            | Self::ChangeRoutineAccess { .. }
            | Self::ChangeTypeAccess { .. }
            | Self::ChangeEnumAccess { .. }
            | Self::ChangeForeignDataWrapperAccess { .. }
            | Self::ChangeForeignServerAccess { .. } => true,
            Self::All { conditions } | Self::Any { conditions } => {
                conditions.iter().any(Self::uses_access)
            }
            Self::Not { condition } => condition.uses_access(),
            _ => false,
        }
    }

    fn matches(&self, schema: &str, before: &Ddl, after: &Ddl) -> bool {
        let table = |ddl: &Ddl, name: &str| {
            ddl.schemas
                .get(schema)
                .and_then(|schema| schema.tables.get(name))
                .is_some()
        };
        let same_column = |ddl: &Ddl, name: &str, column: &str| {
            ddl.schemas
                .get(schema)
                .and_then(|schema| schema.tables.get(name))
                .and_then(|table| table.columns.iter().find(|item| item.name == column))
                .cloned()
        };
        let enum_type = |ddl: &Ddl, name: &str| {
            ddl.schemas
                .get(schema)
                .and_then(|contents| contents.enums.get(name))
                .cloned()
        };
        let objects = |ddl: &Ddl, selector: &ObjectSelector| {
            ddl.schemas
                .get(schema)
                .into_iter()
                .flat_map(|contents| contents.objects.iter())
                .filter(|(_, object)| selector.matches(object))
                .map(|(key, object)| (key.clone(), object.clone()))
                .collect::<Vec<_>>()
        };
        match self {
            Condition::ChangeSchemaAccess => before
                .schemas
                .get(schema)
                .and_then(|contents| contents.access.as_ref())
                .zip(
                    after
                        .schemas
                        .get(schema)
                        .and_then(|contents| contents.access.as_ref()),
                )
                .is_some_and(|(previous, requested)| previous != requested),
            Condition::ChangeRelationAccess { name } => before
                .schemas
                .get(schema)
                .and_then(|schema| schema.relation_access.get(name))
                .zip(
                    after
                        .schemas
                        .get(schema)
                        .and_then(|schema| schema.relation_access.get(name)),
                )
                .is_some_and(|(old, new)| old != new),
            Condition::ChangeRoutineAccess { object } | Condition::ChangeTypeAccess { object } => {
                let old = objects(before, object);
                objects(after, object).iter().any(|(key, next)| {
                    old.iter().any(|(previous_key, previous)| {
                        previous_key == key
                            && match self {
                                Self::ChangeRoutineAccess { .. } => previous
                                    .routine_access
                                    .as_ref()
                                    .zip(next.routine_access.as_ref())
                                    .is_some_and(|(previous, next)| previous != next),
                                Self::ChangeTypeAccess { .. } => previous
                                    .type_access
                                    .as_ref()
                                    .zip(next.type_access.as_ref())
                                    .is_some_and(|(previous, next)| previous != next),
                                _ => unreachable!(),
                            }
                    })
                })
            }
            Condition::AddTable { table: name } => !table(before, name) && table(after, name),
            Condition::RemoveTable { table: name } => table(before, name) && !table(after, name),
            Condition::ChangePersistence { table: name } => {
                let persistence = |ddl: &Ddl| {
                    ddl.schemas
                        .get(schema)
                        .and_then(|contents| contents.tables.get(name))
                        .map(|table| table.persistence.clone())
                };
                persistence(before)
                    .zip(persistence(after))
                    .is_some_and(|(old, new)| old != new)
            }
            Condition::AddColumn {
                table: name,
                column,
            } => {
                same_column(before, name, column).is_none()
                    && same_column(after, name, column).is_some()
            }
            Condition::RemoveColumn {
                table: name,
                column,
            } => {
                same_column(before, name, column).is_some()
                    && same_column(after, name, column).is_none()
            }
            Condition::ChangeColumn {
                table: name,
                column,
            } => {
                let older = same_column(before, name, column);
                let newer = same_column(after, name, column);
                older
                    .zip(newer)
                    .is_some_and(|(old, new)| !old.same_catalogue_definition(&new))
            }
            Condition::AddEnum { name } => {
                enum_type(before, name).is_none() && enum_type(after, name).is_some()
            }
            Condition::RemoveEnum { name } => {
                enum_type(before, name).is_some() && enum_type(after, name).is_none()
            }
            Condition::ChangeEnum { name } => enum_type(before, name)
                .zip(enum_type(after, name))
                .is_some_and(|(old, new)| old.values != new.values || old.comment != new.comment),
            Condition::ChangeEnumAccess { name } => enum_type(before, name)
                .and_then(|definition| definition.access)
                .zip(enum_type(after, name).and_then(|definition| definition.access))
                .is_some_and(|(old, new)| old != new),
            Condition::ChangeForeignDataWrapperAccess { name } => before
                .foreign_data
                .wrappers
                .get(name)
                .and_then(|wrapper| wrapper.access.as_ref())
                .zip(
                    after
                        .foreign_data
                        .wrappers
                        .get(name)
                        .and_then(|wrapper| wrapper.access.as_ref()),
                )
                .is_some_and(|(old, new)| old != new),
            Condition::ChangeForeignServerAccess { name } => before
                .foreign_data
                .servers
                .get(name)
                .and_then(|server| server.access.as_ref())
                .zip(
                    after
                        .foreign_data
                        .servers
                        .get(name)
                        .and_then(|server| server.access.as_ref()),
                )
                .is_some_and(|(old, new)| old != new),
            Condition::AddPublication { name } => {
                !before.publications.contains_key(name) && after.publications.contains_key(name)
            }
            Condition::RemovePublication { name } => {
                before.publications.contains_key(name) && after.remove_publications.contains(name)
            }
            Condition::ChangePublication { name } => before
                .publications
                .get(name)
                .zip(after.publications.get(name))
                .is_some_and(|(current, desired)| current.changes_to(desired)),
            Condition::AddObject { object } => {
                let old = objects(before, object);
                objects(after, object)
                    .iter()
                    .any(|(key, _)| old.iter().all(|(previous, _)| previous != key))
            }
            Condition::RemoveObject { object } => {
                let new = objects(after, object);
                objects(before, object)
                    .iter()
                    .any(|(key, _)| new.iter().all(|(next, _)| next != key))
            }
            Condition::ChangeObject { object } => {
                let old = objects(before, object);
                objects(after, object).iter().any(|next| {
                    old.iter().any(|previous| {
                        if previous.0 != next.0 {
                            return false;
                        }
                        let mut baseline = previous.1.clone();
                        if next.1.owner.is_none() {
                            baseline.owner = None;
                        }
                        if next.1.aggregate_access.is_none() {
                            baseline.aggregate_access = None;
                        }
                        baseline.routine_access.clone_from(&next.1.routine_access);
                        if next.1.text_search.is_none() {
                            baseline.text_search = None;
                        }
                        baseline.type_access.clone_from(&next.1.type_access);
                        if baseline.kind == Kind::Trigger {
                            // Match reconciliation: omitted comments are kept, and
                            // PostgreSQL may discard comments from the SQL definition.
                            if next.1.comment.is_none() {
                                baseline.comment = None;
                            }
                            if baseline.same_definition(&next.1) {
                                baseline.definition.clone_from(&next.1.definition);
                            }
                        }
                        baseline != next.1
                    })
                })
            }
            Condition::ChangeOperator { identity } => before
                .schemas
                .get(schema)
                .and_then(|contents| contents.operators.get(identity))
                .zip(
                    after
                        .schemas
                        .get(schema)
                        .and_then(|contents| contents.operators.get(identity)),
                )
                .is_some_and(|(current, target)| current.changes_to(target)),
            Condition::ChangeOperatorClass { name, method } => {
                let key = super::operator_class::key(name, method);
                before
                    .schemas
                    .get(schema)
                    .and_then(|schema| schema.operator_classes.get(&key))
                    .zip(
                        after
                            .schemas
                            .get(schema)
                            .and_then(|schema| schema.operator_classes.get(&key)),
                    )
                    .is_some_and(|(current, target)| current.changes_to(target))
            }
            Condition::ChangeOperatorFamily { name, method } => {
                let key = super::operator_class::key(name, method);
                before
                    .schemas
                    .get(schema)
                    .and_then(|schema| schema.operator_families.get(&key))
                    .zip(
                        after
                            .schemas
                            .get(schema)
                            .and_then(|schema| schema.operator_families.get(&key)),
                    )
                    .is_some_and(|(current, target)| current.changes_to(target))
            }
            Condition::Exists { snapshot, subject } => subject.in_snapshot(
                schema,
                match snapshot {
                    Snapshot::Before => before,
                    Snapshot::After => after,
                },
            ),
            Condition::Not { condition } => !condition.matches(schema, before, after),
            Condition::All { conditions } => {
                !conditions.is_empty()
                    && conditions
                        .iter()
                        .all(|condition| condition.matches(schema, before, after))
            }
            Condition::Any { conditions } => conditions
                .iter()
                .any(|condition| condition.matches(schema, before, after)),
        }
    }
}
