use uuid::Uuid;

use super::{Action, Kind, Object, Plan, Policy, Schema, Subject, ident, literal, qualified};

impl Plan {
    pub(super) fn replace_materialized_view(
        &mut self,
        schema: &str,
        before: &Schema,
        after: &Schema,
        old: &Object,
        new: &Object,
        policy: &Policy,
    ) {
        if !policy.prune
            && !policy
                .contractions
                .is_some_and(|targets| targets.object(old))
        {
            self.drop_object(schema, old, policy);
            return;
        }

        let is_index = |object: &Object| {
            object.kind == Kind::Index && object.parent.as_deref() == Some(new.name.as_str())
        };
        let old_indexes: Vec<_> = before
            .objects
            .values()
            .filter(|object| is_index(object))
            .collect();
        let new_indexes: Vec<_> = after
            .objects
            .values()
            .filter(|object| is_index(object))
            .collect();
        let mut replacement = new.clone();
        if replacement.storage_options.is_none() {
            replacement.storage_options.clone_from(&old.storage_options);
        }
        if replacement.access_method.is_none() {
            replacement.access_method.clone_from(&old.access_method);
        }
        if replacement.tablespace.is_none() {
            replacement.tablespace.clone_from(&old.tablespace);
        }
        replacement.materialized_unpopulated = true;
        let mut create_view = Plan::default();
        create_view.create_object(schema, &replacement, policy);
        let mut create_indexes = Plan::default();
        for index in &new_indexes {
            let mut index = (*index).clone();
            if index.tablespace.is_none() {
                index.tablespace = before
                    .objects
                    .get(&index.key())
                    .and_then(|old| old.tablespace.clone());
            }
            create_indexes.create_object(schema, &index, policy);
        }
        if !create_view.blockers.is_empty() || !create_indexes.blockers.is_empty() {
            self.blockers.extend(create_view.blockers);
            self.blockers.extend(create_indexes.blockers);
            return;
        }

        let name = qualified(schema, &new.name);
        let staged_name = format!("dbadmin_matview_{}", Uuid::new_v4().simple());
        let staged = qualified(schema, &staged_name);
        let indexes = old_indexes
            .iter()
            .map(|object| literal(&object.name))
            .collect::<Vec<_>>()
            .join(", ");
        let indexes_in_scope = format!("ARRAY[{indexes}]::text[]");
        let owner = |schema: &Schema| {
            schema
                .relation_access
                .get(&new.name)
                .map(|access| literal(access.owner()))
                .unwrap_or_else(|| "NULL::text".into())
        };
        let refresh = if new.materialized_unpopulated {
            String::new()
        } else {
            format!("REFRESH MATERIALIZED VIEW {name};")
        };
        // A materialized view cannot be locked by LOCK TABLE. Rename it in the
        // savepoint to pin its OID before verifying its implicitly dropped indexes.
        let statement = format!(
            include_str!("materialized_rebuild.sql"),
            relation = name,
            relation_literal = literal(&name),
            staged_ident = ident(&staged_name),
            staged_literal = literal(&staged),
            staged_relation = staged,
            indexes = indexes_in_scope,
            expected_owner = owner(before),
            requested_owner = owner(after),
            create_view = commands(create_view),
            refresh = refresh,
            create_indexes = commands(create_indexes),
        );
        self.push(
            58,
            Subject::object(schema, new),
            Action::Create,
            format!("DO {}", literal(&statement)),
        );
        self.related_event(Subject::object(schema, old), Action::Drop);
        for index in old_indexes {
            self.related_event(Subject::object(schema, index), Action::Drop);
        }
        for index in new_indexes {
            self.related_event(Subject::object(schema, index), Action::Create);
        }
    }
}

fn commands(mut plan: Plan) -> String {
    plan.sort();
    plan.steps
        .iter()
        .map(|step| format!("EXECUTE {};", literal(&step.sql)))
        .collect::<Vec<_>>()
        .join("\n")
}
