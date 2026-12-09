use std::collections::{BTreeMap, BTreeSet};

use super::{
    Ddl, Filters, Kind, Plan, Schema,
    event::{Action, Subject},
    literal, object_key, qualified,
};
use crate::core::dbadmin::{
    DbAdminError,
    driver::postgresql::triggers::{CloneMetadata, TriggerIdentity, TriggerMode},
};

fn within(schemas: &BTreeMap<String, Schema>, metadata: &CloneMetadata) -> bool {
    let root = &metadata.root;
    let leaf = &metadata.trigger;
    schemas.get(&root.schema).is_some_and(|schema| {
        schema.tables.get(&root.table).is_some_and(|table| {
            table
                .partition
                .as_ref()
                .is_some_and(|partition| partition.key.is_some())
        }) && schema
            .objects
            .contains_key(&object_key(Kind::Trigger, &root.table, &root.name, None))
    }) && schemas.get(&leaf.schema).is_some_and(|schema| {
        schema.tables.get(&leaf.table).is_some_and(|table| {
            table
                .partition
                .as_ref()
                .is_some_and(|partition| partition.parent.is_some())
        })
    })
}

pub(super) fn retain(ddl: &mut Ddl, filters: &Filters) {
    let schemas = &ddl.schemas;
    ddl.partition_trigger_clones.retain(|metadata| {
        let leaf = &metadata.trigger;
        within(schemas, metadata) && filters.matches_trigger(&leaf.schema, &leaf.table, &leaf.name)
    });
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    let mut identities = BTreeSet::new();
    for metadata in &ddl.partition_trigger_clones {
        let leaf = &metadata.trigger;
        if !within(&ddl.schemas, metadata)
            || metadata.root == *leaf
            || metadata.root.name != leaf.name
            || TriggerMode::from_code(&metadata.mode).is_err()
            || metadata
                .comment
                .as_ref()
                .is_some_and(|comment| comment.contains('\0'))
            || !identities.insert(leaf)
        {
            return Err(DbAdminError::Plan(format!(
                "Invalid metadata for partition trigger clone {}",
                leaf.key()
            )));
        }
    }
    Ok(())
}

pub(super) fn plan(
    before: &Ddl,
    after: &Ddl,
    created: &BTreeSet<TriggerIdentity>,
    plan: &mut Plan,
) {
    let existing: BTreeMap<_, _> = before
        .partition_trigger_clones
        .iter()
        .map(|metadata| (&metadata.trigger, metadata))
        .collect();
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for metadata in &after.partition_trigger_clones {
        if created.contains(&metadata.root)
            || existing.get(&metadata.trigger).copied() != Some(metadata)
        {
            groups.entry(&metadata.root).or_default().push(metadata);
        }
    }
    for (root, clones) in groups {
        let Ok(payload) = serde_json::to_string(&clones) else {
            plan.blockers.push(format!(
                "Could not encode partition trigger clone metadata for {}",
                root.key()
            ));
            continue;
        };
        let relation = qualified(&root.schema, &root.table);
        let statement = format!(
            include_str!("trigger_clones_restore.sql"),
            payload = literal(&payload),
            root_relation = relation,
            root_literal = literal(&relation),
            root_name = literal(&root.name),
            scope_error = literal(&format!(
                "Partition trigger clones do not match {}",
                root.key()
            )),
        );
        plan.push(
            86,
            subject(&clones[0].trigger),
            Action::Alter,
            format!("DO {}", literal(&statement)),
        );
        for clone in &clones[1..] {
            plan.related_event(subject(&clone.trigger), Action::Alter);
        }
    }
}

fn subject(trigger: &TriggerIdentity) -> Subject<'_> {
    Subject {
        schema: &trigger.schema,
        object: &trigger.name,
        parent: Some(&trigger.table),
        sender: super::event::Sender::Object(Kind::Trigger),
    }
}
