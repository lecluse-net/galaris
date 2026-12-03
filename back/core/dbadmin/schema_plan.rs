//! Compare the live database and the materialized SQL target as PostgreSQL catalogs.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Definition, LiveTable, SchemaComparison, TargetColumn, TargetTable};

#[derive(Deserialize)]
struct Catalog {
    tables: Vec<String>,
    columns: Vec<(String, String, bool, Option<String>)>,
    enums: Vec<(String, String)>,
    constraints: Vec<(String, String, String, String, bool)>,
    defaults: Vec<(String, String, String)>,
    foreign_keys: Vec<(String, String, Vec<String>, String, Vec<String>, Value)>,
    indexes: Vec<(String, String, Value)>,
    generated: Vec<(String, String, Option<String>)>,
}

#[derive(Default)]
struct Table {
    columns: BTreeMap<String, TargetColumn>,
    definitions: Vec<Definition>,
}

struct Snapshot {
    tables: BTreeMap<String, Table>,
    enums: BTreeMap<String, Vec<String>>,
}

impl Snapshot {
    fn read(evidence: &str) -> Result<Self, String> {
        let catalog: Catalog = serde_json::from_str(evidence)
            .map_err(|error| format!("invalid DbAdmin schema catalog: {error}"))?;
        let mut tables = BTreeMap::new();
        for name in catalog.tables {
            tables.insert(name, Table::default());
        }
        for (table, name, nullable, definition) in catalog.columns {
            let table = lookup(&mut tables, &table)?;
            if let Some(definition) = definition {
                table.define("column_type", name.clone(), definition);
            }
            table.columns.insert(name, TargetColumn {
                nullable,
                has_server_default: false,
                implicit_sequence_default: false,
            });
        }
        for (table, name, expression) in catalog.defaults {
            let table = lookup(&mut tables, &table)?;
            table.with_default(&name)?;
            table.define("column_default", name, expression);
        }
        for (table, name, expression) in catalog.generated {
            let table = lookup(&mut tables, &table)?;
            table.with_default(&name)?;
            table.define("generated_column", name, expression.unwrap_or_else(|| "identity".into()));
        }
        for (table, name, columns, remote, remote_columns, options) in catalog.foreign_keys {
            lookup(&mut tables, &table)?.define("foreign_key", name, json!({
                "columns": columns, "table": remote, "remote": remote_columns, "options": options,
            }).to_string());
        }
        for (table, name, definition) in catalog.indexes {
            lookup(&mut tables, &table)?.define("index", name, definition.to_string());
        }
        for (table, name, kind, definition, validated) in catalog.constraints {
            lookup(&mut tables, &table)?.define("constraint", name, json!({
                "kind": kind, "definition": definition, "validated": validated,
            }).to_string());
        }
        let mut enums = BTreeMap::<_, Vec<_>>::new();
        for (name, value) in catalog.enums {
            enums.entry(name).or_default().push(value);
        }
        Ok(Self { tables, enums })
    }
}

impl Table {
    fn define(&mut self, kind: &str, name: String, definition: String) {
        self.definitions.push(((kind.into(), name), definition));
    }

    fn with_default(&mut self, name: &str) -> Result<(), String> {
        self.columns.get_mut(name)
            .ok_or_else(|| format!("DbAdmin catalog omitted column {name}"))?
            .has_server_default = true;
        Ok(())
    }
}

fn lookup<'a>(tables: &'a mut BTreeMap<String, Table>, name: &str) -> Result<&'a mut Table, String> {
    tables.get_mut(name).ok_or_else(|| format!("DbAdmin catalog omitted table {name}"))
}

pub(crate) fn compare(live: &str, target: &str, fingerprint: String) -> Result<Value, String> {
    let live = Snapshot::read(live)?;
    let target = Snapshot::read(target)?;
    if target.tables.is_empty() {
        return Err("DbAdmin target contains no tables".into());
    }
    let comparison = SchemaComparison {
        live_tables: live.tables.into_iter().map(|(name, table)| {
            let nullable_columns = table.columns.iter()
                .filter(|(_, column)| column.nullable)
                .map(|(name, _)| name.clone())
                .collect::<BTreeSet<_>>();
            (name, LiveTable {
                columns: table.columns.into_keys().collect(),
                nullable_columns,
                definitions: table.definitions,
            })
        }).collect(),
        target_tables: target.tables.into_iter().map(|(name, table)| (name, TargetTable {
            columns: table.columns,
            definitions: table.definitions,
        })).collect(),
        live_enums: live.enums,
        target_enums: target.enums,
    };
    Ok(json!({ "fingerprint": fingerprint, "transitions": comparison.transitions() }))
}
