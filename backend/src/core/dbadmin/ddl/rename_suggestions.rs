use std::collections::BTreeSet;

use super::{Ddl, Kind, Object, Schema, SnapshotComparison, Table, access_method, rename::Rename, valid_schema};

impl SnapshotComparison {
    pub fn suggest_renames(self) -> Vec<Rename> {
        let Self { source, target } = self;
        if !inspectable(&source) || !inspectable(&target) {
            return Vec::new();
        }

        let mut suggestions = Vec::new();
        for (schema, desired) in &target.schemas {
            if !valid_schema(schema) || schema.contains('\0') {
                continue;
            }
            let Some(current) = source.schemas.get(schema) else {
                continue;
            };
            let removed: Vec<_> = current.tables.iter()
                .filter(|(name, _)| !name_in_schema(desired, name))
                .collect();
            let added: Vec<_> = desired.tables.iter()
                .filter(|(name, _)| !name_in_schema(current, name))
                .collect();

            for &(from, old) in &removed {
                let mut matches = added.iter().filter(|(_, table)| *table == old);
                let Some(&(to, new)) = matches.next() else {
                    continue;
                };
                if matches.next().is_some()
                    || removed.iter().filter(|(_, table)| *table == new).nth(1).is_some()
                {
                    continue;
                }
                if !plain_table(&source, schema, from, old)
                    || !plain_table(&target, schema, to, new)
                    || current.relation_access.get(from) != desired.relation_access.get(to)
                    || !same_keys(current, from, desired, to)
                {
                    continue;
                }
                suggestions.push(Rename::Table {
                    schema: schema.clone(),
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
        suggestions
    }
}

fn inspectable(snapshot: &Ddl) -> bool {
    // A filtered snapshot can hide an existing name or an object's dependencies.
    // Raw SQL bodies and non-built-in column types also lack dependency metadata.
    !snapshot.is_filtered()
        && snapshot.renames.is_empty()
        && snapshot.remove_schemas.is_empty()
        && snapshot.migrations.is_empty()
        && snapshot.casts.is_empty()
        && snapshot.transforms.is_empty()
        && snapshot.schemas.values().all(|schema| {
            schema.operators.is_empty() && schema.operator_classes.is_empty()
                && schema.operator_families.is_empty() && schema.objects.values().all(|object| {
                matches!(object.kind, Kind::Sequence | Kind::PrimaryConstraint | Kind::UniqueConstraint)
            }) && schema.tables.values().all(|table| {
                table.columns.iter().all(|column| plain_type(&column.data_type))
            })
        })
}

fn name_in_schema(schema: &Schema, name: &str) -> bool {
    schema.tables.contains_key(name)
        || schema.enums.contains_key(name)
        || schema.objects.values().any(|object| object.name == name)
}

fn plain_table(snapshot: &Ddl, schema: &str, name: &str, table: &Table) -> bool {
    !name.is_empty()
        && !name.contains('\0')
        && matches!(table.persistence.as_str(), "p" | "u")
        && table.partition.is_none()
        && table.partition_index_tablespaces.is_empty()
        && table.inherits.is_empty()
        && table.foreign.is_none()
        && table.access_method.as_ref().is_none_or(|method| {
            matches!(method, access_method::Selection::Name(name) if name == "heap")
        })
        && table.row_security.is_default()
        && table.replica_identity.is_none()
        && table.columns.iter().all(|column| {
            !column.name.is_empty()
                && !column.name.contains('\0')
                && column.default.is_none()
                && column.identity.is_empty()
                && column.identity_sequence.is_none()
                && !column.generated
                && column.collation.is_none()
                && column.inheritance.is_local()
        })
        && table.columns.iter().map(|column| &column.name).collect::<BTreeSet<_>>().len()
            == table.columns.len()
        && !snapshot.schemas[schema].objects.values().any(|object| {
            object.owning_table() == Some(name)
                && !matches!(object.kind, Kind::PrimaryConstraint | Kind::UniqueConstraint)
        })
        && !snapshot.schemas.values().flat_map(|contents| contents.tables.values()).any(|child| {
            child.inherits.iter()
                .chain(child.partition.iter().filter_map(|partition| partition.parent.as_ref()))
                .any(|(parent_schema, parent)| parent_schema == schema && parent == name)
        })
        && !snapshot.publications.values().any(|publication| {
            publication.all_tables || publication.schemas.contains(schema)
                || publication.tables.iter().any(|member| member.schema == schema && member.table == name)
        })
}

fn table_keys<'a>(schema: &'a Schema, table: &'a str) -> impl Iterator<Item = &'a Object> {
    schema.objects.values().filter(move |object| object.parent.as_deref() == Some(table))
}

fn same_keys(previous: &Schema, from: &str, desired: &Schema, to: &str) -> bool {
    let old_keys: Vec<_> = table_keys(previous, from).collect();
    let new_keys: Vec<_> = table_keys(desired, to).collect();
    old_keys.len() == new_keys.len() && old_keys.into_iter().zip(new_keys).all(|(old, new)| {
        // The native table rename keeps primary and unique keys under their
        // own names. Their parent property is the only expected difference.
        let mut renamed = old.clone();
        renamed.parent = Some(to.to_owned());
        &renamed == new
    })
}

fn plain_type(name: &str) -> bool {
    matches!(
        name,
        "smallint" | "integer" | "bigint" | "boolean" | "text" | "bytea" | "uuid"
            | "numeric" | "real" | "double precision" | "json" | "jsonb" | "date"
            | "timestamp without time zone" | "timestamp with time zone"
    )
}
