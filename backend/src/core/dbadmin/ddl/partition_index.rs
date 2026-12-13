use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{
    Ddl, Kind, Object, Plan, Schema,
    event::{Action, Subject},
    qualified, valid_schema,
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Parent {
    pub(super) schema: String,
    pub(super) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Node {
    pub(super) partitioned: bool,
    pub(super) valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) backing_constraint: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) parent: Option<Parent>,
}

impl Node {
    pub(super) fn object_kind(&self) -> Kind {
        self.backing_constraint.unwrap_or(Kind::Index)
    }
}

fn index<'a>(schema: &'a Schema, name: &str) -> Option<&'a Object> {
    schema
        .objects
        .values()
        .find(|object| object.kind.is_indexed() && object.name == name)
}

pub(super) fn plan(before: &Ddl, after: &Ddl, plan: &mut Plan) {
    for (schema, contents) in &before.schemas {
        if !after.schemas.contains_key(schema) && !after.remove_schemas.contains(schema) {
            continue;
        }
        for (name, node) in &contents.incomplete_partition_indexes {
            if !after.schemas.get(schema).is_some_and(|desired| {
                desired.incomplete_partition_indexes.get(name) == Some(node)
                    && index(contents, name)
                        .zip(index(desired, name))
                        .is_some_and(|(current, target)| current.same_definition(target))
            }) {
                plan.blockers.push(format!(
                    "Changing existing incomplete partition index {} requires an explicit migration",
                    qualified(schema, name),
                ));
            }
        }
    }

    for (schema, desired) in &after.schemas {
        for (name, node) in &desired.incomplete_partition_indexes {
            let identity = qualified(schema, name);
            let Some(object) =
                index(desired, name).filter(|object| object.kind == node.object_kind())
            else {
                plan.blockers.push(format!(
                    "Missing definition for incomplete partition index {identity}"
                ));
                continue;
            };
            if !valid_schema(schema)
                || !valid_name(name)
                || !node.partitioned && (!node.valid || node.parent.is_none())
                || node.backing_constraint.is_some_and(|kind| {
                    !matches!(
                        kind,
                        Kind::PrimaryConstraint
                            | Kind::UniqueConstraint
                            | Kind::ExclusionConstraint
                    ) || !node.valid
                        || node.parent.is_none()
                })
                || node.parent.as_ref().is_some_and(|parent| {
                    !valid_schema(&parent.schema)
                        || !valid_name(&parent.schema)
                        || !valid_name(&parent.name)
                        || (parent.schema == *schema && parent.name == *name)
                })
            {
                plan.blockers.push(format!(
                    "Invalid incomplete partition index metadata for {identity}"
                ));
                continue;
            }
            if let Some(current) = before.schemas.get(schema)
                && index(current, name).is_some()
            {
                if current.incomplete_partition_indexes.get(name) != Some(node) {
                    plan.blockers.push(format!(
                        "Changing existing incomplete partition index {identity} requires an explicit migration"
                    ));
                }
                continue;
            }
            if node.partitioned
                && let Some(table) = object.owning_table()
            {
                plan.defer_partition_index_creation(
                    schema,
                    object,
                    &declared_partitions(after, schema, table),
                );
            }
            let Some(parent) = &node.parent else { continue };
            if !after.schemas.get(&parent.schema).is_some_and(|contents| {
                contents
                    .incomplete_partition_indexes
                    .get(&parent.name)
                    .is_some_and(|node| node.partitioned)
                    && index(contents, &parent.name).is_some()
            }) || before
                .schemas
                .get(&parent.schema)
                .is_some_and(|contents| index(contents, &parent.name).is_some())
            {
                plan.blockers.push(format!(
                    "Incomplete partition index {identity} requires its new parent {} in the DDL scope",
                    qualified(&parent.schema, &parent.name),
                ));
                continue;
            }
            let parent = qualified(&parent.schema, &parent.name);
            plan.push(
                71,
                Subject::object(schema, object),
                Action::Alter,
                format!("ALTER INDEX {parent} ATTACH PARTITION {identity}"),
            );
        }
    }
}

fn declared_partitions<'a>(ddl: &'a Ddl, schema: &'a str, table: &'a str) -> Vec<String> {
    let root = (schema, table);
    let mut relations = BTreeSet::from([root]);
    loop {
        let declared = &relations;
        let partitions = ddl
            .schemas
            .iter()
            .flat_map(|(schema, contents)| {
                contents.tables.iter().filter_map(move |(name, table)| {
                    let (parent_schema, parent_name) = table.partition.as_ref()?.parent.as_ref()?;
                    declared
                        .contains(&(parent_schema.as_str(), parent_name.as_str()))
                        .then_some((schema.as_str(), name.as_str()))
                })
            })
            .collect::<Vec<_>>();
        let previous_count = relations.len();
        relations.extend(partitions);
        if relations.len() == previous_count {
            break;
        }
    }
    relations.remove(&root);
    relations
        .into_iter()
        .map(|(schema, name)| qualified(schema, name))
        .collect()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 63 && !name.contains('\0')
}
