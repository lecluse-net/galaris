use std::collections::{BTreeMap, BTreeSet};

use super::{Column, Kind, Object, Schema, Table};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DefinitionKind {
    ColumnType,
    ColumnDefault,
    Index,
    ForeignKey,
    PrimaryKey,
    UniqueConstraint,
    CheckConstraint,
    ExclusionConstraint,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DefinitionChange<'a> {
    pub table_name: &'a str,
    pub object_name: &'a str,
    pub kind: DefinitionKind,
    pub live_definition: Option<&'a str>,
    pub target_definition: Option<&'a str>,
}

impl DefinitionKind {
    fn of(object: &Object) -> Option<Self> {
        if object.parent_schema.is_some() {
            return None;
        }
        Some(match object.kind {
            Kind::Index => Self::Index,
            Kind::RefConstraint => Self::ForeignKey,
            Kind::PrimaryConstraint => Self::PrimaryKey,
            Kind::UniqueConstraint => Self::UniqueConstraint,
            Kind::CheckConstraint => Self::CheckConstraint,
            Kind::ExclusionConstraint => Self::ExclusionConstraint,
            _ => return None,
        })
    }
}

fn columns(table: &Table) -> BTreeMap<&str, &Column> {
    table
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column))
        .collect()
}

fn ordinary_default(column: &Column) -> Option<&str> {
    if column.generated {
        None
    } else {
        column.default.as_deref()
    }
}

pub(in crate::core::dbadmin) fn between<'a>(
    live: &'a Schema,
    target: &'a Schema,
) -> Vec<DefinitionChange<'a>> {
    let mut changes = Vec::new();
    let shared = |table: &str| live.tables.contains_key(table) && target.tables.contains_key(table);
    for (table_name, table) in &live.tables {
        let Some(wanted) = target.tables.get(table_name) else {
            continue;
        };
        let (before, after) = (columns(table), columns(wanted));
        for object_name in before
            .keys()
            .chain(after.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            let (old, new) = (
                before.get(object_name).copied(),
                after.get(object_name).copied(),
            );
            for (kind, live_definition, target_definition) in [
                (
                    DefinitionKind::ColumnType,
                    old.map(|col| col.data_type.as_str()),
                    new.map(|col| col.data_type.as_str()),
                ),
                (
                    DefinitionKind::ColumnDefault,
                    old.and_then(ordinary_default),
                    new.and_then(ordinary_default),
                ),
            ] {
                if live_definition != target_definition {
                    changes.push(DefinitionChange {
                        table_name,
                        object_name,
                        kind,
                        live_definition,
                        target_definition,
                    });
                }
            }
        }
    }

    let mut matched = BTreeSet::new();
    for (key, wanted) in &target.objects {
        let (Some(kind), Some(table_name)) = (
            DefinitionKind::of(wanted),
            wanted.parent.as_deref().filter(|table| shared(table)),
        ) else {
            continue;
        };
        let previous = live
            .objects
            .get_key_value(key)
            .or_else(|| live.model_constraint_alias(target, wanted, &matched));
        let live_definition = if let Some((old_key, actual)) = previous {
            matched.insert(old_key.clone());
            if actual.same_definition(wanted) {
                continue;
            }
            Some(actual.definition.as_str())
        } else {
            None
        };
        changes.push(DefinitionChange {
            table_name,
            object_name: &wanted.name,
            kind,
            live_definition,
            target_definition: Some(&wanted.definition),
        });
    }
    for (key, actual) in &live.objects {
        if matched.contains(key) {
            continue;
        }
        let (Some(kind), Some(table_name)) = (
            DefinitionKind::of(actual),
            actual.parent.as_deref().filter(|table| shared(table)),
        ) else {
            continue;
        };
        changes.push(DefinitionChange {
            table_name,
            object_name: &actual.name,
            kind,
            live_definition: Some(&actual.definition),
            target_definition: None,
        });
    }
    changes.sort_by_key(|change| (change.table_name, change.kind, change.object_name));
    changes
}

#[cfg(test)]
#[path = "../tests/ddl/definition_changes/mod.rs"]
mod tests;
