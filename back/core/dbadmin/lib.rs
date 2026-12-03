//! Determine the DbAdmin transition set from normalized public schema evidence.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

mod action_journal;
pub mod atlas;
mod atlas_sync;
mod atlas_target;
pub mod bootstrap;
pub mod dataset_merge;
mod enum_evidence;
mod enum_upgrade;
mod expansion_receipt;
mod failure_evidence;
pub mod fresh_schema;
mod journal;
pub mod native_action;
pub mod native_data;
pub mod orchestration;
pub mod postgres;
mod release_obligations;
mod schema_plan;
pub mod sync_lock;
pub mod synchronize;
mod upgrade_after_dataset;
mod upgrade_admission;
mod upgrade_contraction;
mod upgrade_finish;
pub mod upgrade_expansion;
pub mod upgrade_preflight;
pub mod upgrade_resume;

const JOURNAL_TABLES: [(&str, &str); 4] = [
    ("dbadmin_runs", include_str!("schema/dbadmin_runs.sql")),
    ("dbadmin_actions", include_str!("schema/dbadmin_actions.sql")),
    ("dbadmin_issues", include_str!("schema/dbadmin_issues.sql")),
    ("dbadmin_action_revisions", include_str!("schema/dbadmin_action_revisions.sql")),
];

const CANONICAL_SQL: &str = concat!(
    include_str!("schema/dbadmin_runs.sql"),
    include_str!("schema/dbadmin_actions.sql"),
    include_str!("schema/dbadmin_issues.sql"),
    include_str!("schema/dbadmin_action_revisions.sql"),
    include_str!("schema/public.sql"),
);

const APPLICATION_NAME: &str = "galaris-dbadmin";

type Definition = ((String, String), String);

#[derive(Deserialize)]
struct LiveTable {
    columns: BTreeSet<String>,
    nullable_columns: BTreeSet<String>,
    definitions: Vec<Definition>,
}

#[derive(Deserialize)]
struct TargetTable {
    columns: BTreeMap<String, TargetColumn>,
    definitions: Vec<Definition>,
}

#[derive(Deserialize)]
struct TargetColumn {
    nullable: bool,
    has_server_default: bool,
    implicit_sequence_default: bool,
}

#[derive(Deserialize)]
struct SchemaComparison {
    live_tables: BTreeMap<String, LiveTable>,
    target_tables: BTreeMap<String, TargetTable>,
    live_enums: BTreeMap<String, Vec<String>>,
    target_enums: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Default)]
struct SchemaTransitions<'a> {
    added_tables: Vec<&'a str>,
    removed_tables: Vec<&'a str>,
    added_columns: Vec<String>,
    removed_columns: Vec<String>,
    required_columns: Vec<RequiredColumn<'a>>,
    enums: Vec<EnumTransition<'a>>,
    definitions: Vec<DefinitionTransition<'a>>,
}

#[derive(Serialize)]
struct RequiredColumn<'a> {
    table_name: &'a str,
    column_name: &'a str,
}

#[derive(Serialize)]
struct EnumTransition<'a> {
    name: &'a str,
    live_values: &'a [String],
    target_values: &'a [String],
}

#[derive(Serialize)]
struct DefinitionTransition<'a> {
    table_name: &'a str,
    object_name: &'a str,
    kind: &'a str,
    live_definition: Option<&'a str>,
    target_definition: Option<&'a str>,
}

impl SchemaComparison {
    fn transitions(&self) -> SchemaTransitions<'_> {
        let mut transitions = SchemaTransitions::default();
        for (table_name, target) in &self.target_tables {
            let Some(live) = self.live_tables.get(table_name) else {
                transitions.added_tables.push(table_name);
                continue;
            };
            transitions.compare_table(table_name, live, target);
        }
        for table_name in self.live_tables.keys() {
            if !self.target_tables.contains_key(table_name) {
                transitions.removed_tables.push(table_name);
            }
        }
        for (name, target_values) in &self.target_enums {
            if let Some(live_values) = self.live_enums.get(name)
                && live_values != target_values
            {
                transitions.enums.push(EnumTransition {
                    name,
                    live_values,
                    target_values,
                });
            }
        }
        transitions
    }
}

impl<'a> SchemaTransitions<'a> {
    fn compare_table(&mut self, table_name: &'a str, live: &'a LiveTable, target: &'a TargetTable) {
        for (column_name, column) in &target.columns {
            if !live.columns.contains(column_name) {
                self.added_columns
                    .push(format!("{table_name}.{column_name}"));
                if !column.nullable && !column.has_server_default {
                    self.required_columns.push(RequiredColumn {
                        table_name,
                        column_name,
                    });
                }
            }
        }
        for column_name in &live.columns {
            if let Some(column) = target.columns.get(column_name) {
                if !column.nullable && live.nullable_columns.contains(column_name) {
                    self.required_columns.push(RequiredColumn {
                        table_name,
                        column_name,
                    });
                }
            } else {
                self.removed_columns
                    .push(format!("{table_name}.{column_name}"));
            }
        }
        self.compare_definitions(table_name, live, target);
    }

    fn compare_definitions(
        &mut self,
        table_name: &'a str,
        live: &'a LiveTable,
        target: &'a TargetTable,
    ) {
        if live.definitions.is_empty() {
            return;
        }
        let observed: BTreeMap<_, _> = live
            .definitions
            .iter()
            .map(|(key, value)| (key, value))
            .collect();
        let wanted: BTreeMap<_, _> = target
            .definitions
            .iter()
            .map(|(key, value)| (key, value))
            .collect();
        for key in observed
            .keys()
            .chain(wanted.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            let (kind, name) = key;
            let previous = observed.get(key).map(|value| value.as_str());
            let desired = wanted.get(key).map(|value| value.as_str());
            if kind == "column_type" && previous.is_none() && live.columns.contains(name) {
                // A type unknown to reflection does not prove a type change.
                continue;
            }
            if kind == "column_default"
                && desired.is_none()
                && previous.is_some_and(|value| value.starts_with("nextval("))
                && target
                    .columns
                    .get(name)
                    .is_some_and(|column| column.implicit_sequence_default)
            {
                continue;
            }
            if previous != desired {
                self.definitions.push(DefinitionTransition {
                    table_name,
                    object_name: name,
                    kind,
                    live_definition: previous,
                    target_definition: desired,
                });
            }
        }
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let comparison: SchemaComparison =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid DbAdmin schema evidence")?;
    let result = serde_json::to_value(comparison.transitions())
        .map_err(|_| "could not encode DbAdmin transitions")?;
    send(output, result)
}
