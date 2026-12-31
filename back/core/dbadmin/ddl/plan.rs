use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::{
    Column, Ddl, Kind, Object, ReplicaIdentity, Schema, Table, enums, foreign, ident, inheritance,
    inspect, literal, migrate, qualified, search_path, valid_schema,
};
use super::super::driver::postgresql::{
    catalog, triggers::{ReplacementOptions, Transition, TriggerMode},
};
use super::super::dataset::{
    Dataset,
    sources::{Selection, TableReport},
};
use super::super::{DbAdminError, LOCK_KEY};

use super::event::{Action, Event, Listener, Sender, Structural, Subject};

mod materialized;
mod script;
pub(super) mod clear;

const DEFAULT_AFTER_OBJECTS_ORDER: u8 = 60;
const DROP_GENERATION_ORDER: u8 = 39;
const DROP_INHERITED_GENERATION_ORDER: u8 = 40;
const VALIDATE_CONSTRAINT_ORDER: u8 = 92;

fn ordinary_trigger_definition(definition: &str) -> Option<&str> {
    let definition = definition.trim_start();
    const PREFIX: &str = "CREATE TRIGGER ";
    definition.get(..PREFIX.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(PREFIX))?;
    definition.get(PREFIX.len()..)
}

fn trigger_target(
    sql: &str,
) -> Option<super::super::driver::postgresql::triggers::ReplacementTarget> {
    use super::sql_tokens::identifier;
    use super::super::driver::postgresql::triggers::ReplacementTarget;

    let tokens = super::sql_tokens::top_level(sql.trim_end().trim_end_matches(';'))?;
    let name = identifier(tokens.get(4)?.1)?;
    let on = tokens
        .iter()
        .enumerate()
        .skip(5)
        .find_map(|(index, (_, token))| token.eq_ignore_ascii_case("on").then_some(index))?;
    let mut tail = tokens.get(on + 1..)?;
    let mut relation = vec![ident(&identifier(tail.first()?.1)?)];
    tail = &tail[1..];
    while tail.first().is_some_and(|(_, token)| *token == ".") {
        relation.push(ident(&identifier(tail.get(1)?.1)?));
        tail = &tail[2..];
    }
    if relation.len() > 3 {
        return None;
    }
    let mut clauses = tail
        .iter()
        .enumerate()
        .filter(|(_, (_, token))| token.eq_ignore_ascii_case("for"));
    let row = if let Some((index, _)) = clauses.next() {
        if clauses.next().is_some() {
            return None;
        }
        let mut granularity = tail.get(index + 1)?.1;
        if granularity.eq_ignore_ascii_case("each") {
            granularity = tail.get(index + 2)?.1;
        }
        if granularity.eq_ignore_ascii_case("row") {
            true
        } else if granularity.eq_ignore_ascii_case("statement") {
            false
        } else {
            return None;
        }
    } else {
        false
    };
    Some(ReplacementTarget {
        name,
        relation: relation.join("."),
        row,
    })
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    steps: Vec<Step>,
    pub blockers: Vec<String>,
    #[serde(skip_serializing_if = "super::is_false")]
    provisional_schema: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    provisional_blockers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    datasets: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dataset_reports: Vec<TableReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repaired_sequences: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sequence_repair_events: Vec<Event>,
    #[serde(skip_serializing_if = "Option::is_none")]
    migration: Option<migrate::Inspection>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    after_dataset_when: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    after_dataset_decisions: BTreeMap<String, AfterDatasetDecision>,
    #[serde(skip)]
    migration_snapshots: bool,
    #[serde(skip)]
    table_scope: BTreeSet<(String, String)>,
    #[serde(skip)]
    trigger_scope: super::Filters,
    #[serde(skip)]
    base_type_elements: BTreeSet<(String, String)>,
    #[serde(skip)]
    preserve_unspecified_comments: bool,
}

struct DataReports {
    datasets: Vec<TableReport>,
    repaired_sequences: Option<Vec<String>>,
    sequence_repair_events: Vec<Event>,
    after_dataset_decisions: BTreeMap<String, AfterDatasetDecision>,
}

#[derive(Debug, Serialize)]
struct AfterDatasetDecision {
    applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<Event>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotComparison {
    pub(super) source: Ddl,
    pub(super) target: Ddl,
}

impl SnapshotComparison {
    pub fn plan(mut self, prune: bool) -> Result<Plan, DbAdminError> {
        validate_scope(&self.target)?;
        if !self.target.renames.is_empty()
            || !self.target.enum_mappings.is_empty()
            || !self.target.migrations.is_empty()
            || !self.target.datasets.is_empty()
            || !self.target.listeners.is_empty()
            || self.target.repair_sequences
        {
            return Err(DbAdminError::Message(
                "Use DDL diff against PostgreSQL for renames, ENUM mappings, migrations, datasets, listeners or sequence repair",
            ));
        }
        let filters = self.target.reconciliation_filters();
        filters.apply(&mut self.source);
        filters.apply(&mut self.target);
        if filters.selects_foreign_data() {
            filters.apply_foreign_data(&mut self.target, true);
        }
        Ok(compare(&self.source, &self.target, prune))
    }
}

fn validate_scope(target: &Ddl) -> Result<(), DbAdminError> {
    if target
        .remove_schemas
        .iter()
        .any(|name| !valid_schema(name) || name == "public" || target.schemas.contains_key(name))
        || !target.remove_schemas.is_empty() && target.is_filtered()
    {
        return Err(DbAdminError::Message(
            "Schema removals must be explicit, unfiltered, and exclude public and system schemas",
        ));
    }
    target.foreign_data.validate(target)?;
    super::cast::validate(target)?;
    super::transform::validate(target)?;
    super::access_method::validate(target)?;
    super::publication::validate(target)?;
    super::subscription::validate(target)?;
    super::event_trigger::validate(target)?;
    super::language::validate(target)?;
    super::trigger_clones::validate(target)?;
    super::operator_class::validate(target)
}

#[derive(Debug, Serialize)]
struct Step {
    #[serde(skip)]
    order: u8,
    #[serde(flatten)]
    event: Event,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    related_events: Vec<Event>,
    sql: String,
    #[serde(skip)]
    trigger_replacement: Option<ReplacementOptions>,
}

impl Step {
    fn replaces_trigger(&self) -> bool {
        self.trigger_replacement.is_some()
    }

    fn drops_generation(&self) -> bool {
        self.event.sender == Sender::Structural(Structural::Column)
            && self.event.action == Action::Alter
            && matches!(self.order, DROP_GENERATION_ORDER | DROP_INHERITED_GENERATION_ORDER)
    }

    fn changes_persistence(&self) -> bool {
        self.event.sender == Sender::Structural(Structural::Table)
            && self.event.action == Action::Alter
            && (self.sql.ends_with(" SET LOGGED") || self.sql.ends_with(" SET UNLOGGED"))
    }

    fn validates_constraint(&self) -> bool {
        matches!(self.event.sender, Sender::Object(Kind::CheckConstraint | Kind::RefConstraint))
            && self.event.action == Action::Alter
            && self.order == VALIDATE_CONSTRAINT_ORDER
    }

    fn recursive_alter_table(&self) -> Option<&str> {
        if self.sql.starts_with("ALTER TABLE ONLY ")
            || self.sql.starts_with("ALTER FOREIGN TABLE ONLY ")
        {
            return None;
        }
        match (self.event.sender, self.event.action) {
            (
                Sender::Structural(Structural::Column),
                Action::Create | Action::Drop | Action::Rename,
            ) => self.event.parent.as_deref(),
            (Sender::Structural(Structural::Column), Action::Alter)
                if matches!(self.order, 42 | 44 | 91) =>
            {
                self.event.parent.as_deref()
            }
            (Sender::Object(Kind::CheckConstraint), _) => self.event.parent.as_deref(),
            (Sender::Object(Kind::RefConstraint), Action::Alter) if self.validates_constraint() => {
                self.event.parent.as_deref()
            }
            _ => None,
        }
    }
}

struct Policy<'a> {
    prune: bool,
    module_scope: bool,
    contractions: Option<&'a super::super::contraction::Contractions>,
    language_handlers: BTreeSet<(&'a str, &'a str, &'static str)>,
    access_method_handlers: BTreeSet<(&'a str, &'a str)>,
    transform_prerequisites: super::transform::Prerequisites<'a>,
    base_type_routines: BTreeSet<(&'a str, &'a str, &'a str)>,
    type_removals: BTreeSet<(&'a str, &'a str, &'a str)>,
    range_callbacks: BTreeSet<(&'a str, &'a str, &'a str)>,
    range_constructors: BTreeSet<(&'a str, &'a str, &'a str)>,
}

impl Policy<'_> {
    fn is_range_constructor(&self, schema: &str, object: &Object) -> bool {
        super::base_type::routine_key(schema, object)
            .is_some_and(|key| self.range_constructors.contains(&key))
    }

    fn routine_order(&self, schema: &str, object: &Object) -> u8 {
        if super::base_type::routine_key(schema, object)
            .is_some_and(|key| self.base_type_routines.contains(&key))
        {
            super::base_type::ROUTINE_ORDER
        } else if super::base_type::routine_key(schema, object)
            .is_some_and(|key| self.range_callbacks.contains(&key))
        {
            super::base_type::DERIVED_ORDER
        } else if object.kind == Kind::Function
            && object.identity_arguments.as_deref() == Some("internal")
            && self.access_method_handlers.contains(&(schema, object.name.as_str()))
        {
            super::access_method::HANDLER_ORDER
        } else if object.kind == Kind::Function
            && self.language_handlers.contains(&(
                schema,
                object.name.as_str(),
                object.identity_arguments.as_deref().unwrap_or_default(),
            ))
        {
            super::language::HANDLER_ORDER
        } else if self.transform_prerequisites.contains(schema, object) {
            super::transform::FUNCTION_ORDER
        } else {
            50
        }
    }
}

impl Plan {
    fn schema_access(&mut self, schema: &str, old: &Schema, new: &Schema) {
        let Some(access) = &new.access else { return };
        if !access.valid_for(&[super::acl::Privilege::Usage, super::acl::Privilege::Create]) {
            self.blockers
                .push(format!("Invalid privileges for schema {}", ident(schema)));
            return;
        }
        let subject = Subject::structural(Structural::Schema, schema, schema);
        let name = ident(schema);
        let previous = old.access.as_ref();
        if let Some(comment) = self.comment_value(
            previous.and_then(|previous| previous.comment.as_ref()),
            access.comment.as_ref(),
        ) {
            self.push(
                96,
                subject,
                Action::Alter,
                format!("COMMENT ON SCHEMA {name} IS {comment}"),
            );
        }
        let owner_changed = previous.map(|previous| &previous.owner) != Some(&access.owner);
        if owner_changed {
            self.push(
                96,
                subject,
                Action::Alter,
                format!("ALTER SCHEMA {name} OWNER TO {}", ident(&access.owner)),
            );
        }
        if owner_changed || previous.map(|previous| &previous.grants) != Some(&access.grants) {
            if let Some(statement) = super::namespace::statement(access, schema) {
                self.push(97, subject, Action::Alter, statement);
            } else {
                self.blockers
                    .push(format!("Invalid grant chain for schema {name}"));
            }
        }
    }

    pub(super) fn push(&mut self, order: u8, subject: Subject<'_>, action: Action, sql: String) {
        self.steps.push(Step {
            order,
            event: Event::new(subject, action),
            related_events: Vec::new(),
            sql,
            trigger_replacement: None,
        });
    }

    pub(super) fn related_event(&mut self, subject: Subject<'_>, action: Action) {
        if let Some(step) = self.steps.last_mut() {
            step.related_events.push(Event::new(subject, action));
        }
    }

    fn add_enum_replacement(&mut self, group: Option<&enums::ReplacementGroup>) {
        let Some(group) = group else { return };
        let mut events = group.enums.iter().map(|(schema, name)| {
            Event::new(
                Subject::structural(Structural::Enum, schema, name),
                Action::Alter,
            )
        });
        if let Some(event) = events.next() {
            // ENUM evolution precedes objects that resolve these types.
            self.steps.push(Step {
                order: 27,
                event,
                related_events: events
                    .chain(group.partition_tables.keys().map(|(schema, name)| {
                        Event::new(Subject::structural(Structural::Table, schema, name), Action::Alter)
                    }))
                    .collect(),
                sql: group.sql.clone(),
                trigger_replacement: None,
            });
        }
    }

    pub(super) fn remove(&mut self, allow: bool, order: u8, subject: Subject<'_>, sql: String) {
        if allow {
            self.push(order, subject, Action::Drop, sql);
        } else {
            self.blockers.push(format!(
                "Removal needs explicit authorization: {}.{}",
                subject.schema, subject.object
            ));
        }
    }

    fn notify(&mut self, rules: &[Listener]) {
        for step in &mut self.steps {
            // A guarded hook emits its event only when its post-dataset
            // predicate succeeds. Unconditional events remain preflighted.
            if step.order == migrate::AFTER_DATASET_ORDER
                && self.after_dataset_when.contains_key(&step.event.object)
            {
                continue;
            }
            step.event.notify(rules, &mut self.blockers);
            for event in &mut step.related_events {
                event.notify(rules, &mut self.blockers);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.blockers.is_empty()
    }

    pub(in super::super) fn check_model_convergence(&self) -> Result<(), DbAdminError> {
        if self.is_empty() {
            return Ok(());
        }
        let pending = self.steps.iter().take(10).map(|step| {
            let event = &step.event;
            let parent = event
                .parent
                .as_ref()
                .map(|name| format!("{name}."))
                .unwrap_or_default();
            format!(
                "{:?} {:?} {}.{parent}{}",
                event.action, event.sender, event.schema, event.object
            )
        });
        let details = self
            .blockers
            .iter()
            .take(10)
            .cloned()
            .chain(pending)
            .collect::<Vec<_>>();
        Err(DbAdminError::Plan(format!(
            "PostgreSQL schema did not converge ({} remaining operations, {} blockers): {}",
            self.steps.len(),
            self.blockers.len(),
            details.join("; "),
        )))
    }

    pub(in super::super) async fn module(
        connection: &mut PgConnection,
        mut before: Schema,
        after: &Schema,
        tables: &BTreeSet<&str>,
        definitions: &[&super::super::model::Enum],
        contractions: Option<&super::super::contraction::Contractions>,
    ) -> Result<Self, DbAdminError> {
        if contractions.is_some_and(|targets| before.objects.values().any(|object| {
            before.incomplete_partition_indexes.get(&object.name)
                .is_some_and(|node| node.object_kind() == object.kind)
                && targets.object(object)
        })) {
            return Err(DbAdminError::Message(
                "Contracting an incomplete partition index requires an explicit migration",
            ));
        }
        before.restrict_models(tables, after);
        before.objects.retain(|key, object| {
            // Preserve attachments created outside the Rust module catalogue.
            !matches!(
                object.kind,
                Kind::ExtendedStatistics | Kind::Trigger | Kind::Policy
            )
                || after.objects.contains_key(key)
                || contractions.is_some_and(|targets| targets.object(object))
        });
        before
            .enums
            .retain(|name, _| after.enums.contains_key(name));
        let changes = if before.enums.is_empty() {
            enums::Changes::default()
        } else {
            enums::prepare(
                connection,
                &Ddl::from_model_schema(before.clone(), &[]),
                &Ddl::from_model_schema(after.clone(), definitions),
                false,
            )
            .await?
        };
        let mut plan = Self {
            preserve_unspecified_comments: true,
            ..Self::default()
        };
        for (key, sequence) in &after.objects {
            if sequence.kind != Kind::Sequence {
                continue;
            }
            let Some((old_table, old_column)) = before
                .objects
                .get(key)
                .and_then(|object| object.sequence_owner.as_ref())
            else {
                continue;
            };
            if !tables.contains(old_table.as_str()) {
                plan.blockers.push(format!(
                    "Sequence {} belongs to a column outside the Rust model catalogue: {}.{}",
                    qualified("public", &sequence.name),
                    qualified("public", old_table),
                    ident(old_column),
                ));
            }
        }
        plan.add_enum_replacement(changes.replacement.as_ref());
        plan.table_scope.extend(
            before
                .tables
                .keys()
                .chain(after.tables.keys())
                .map(|name| ("public".to_owned(), name.clone())),
        );
        plan.compare_schema(
            "public",
            &before,
            after,
            &Policy {
                prune: false,
                module_scope: true,
                contractions,
                language_handlers: BTreeSet::new(),
                access_method_handlers: BTreeSet::new(),
                transform_prerequisites: Default::default(),
                base_type_routines: super::base_type::routines(after.objects.values()),
                type_removals: BTreeSet::new(),
                range_callbacks: super::base_type::range_callbacks(Some(&before), after).collect(),
                range_constructors: super::base_type::range_constructors([&before, after].into_iter()),
            },
            &changes,
        );
        plan.trigger_transition_events(std::iter::once(("public", after)));
        plan.sort();
        Ok(plan)
    }

    pub(in super::super) async fn serial_sequence_renames(
        connection: &mut PgConnection,
        before: &Schema,
        after: &Schema,
        contractions: &super::super::contraction::Contractions,
    ) -> Result<Self, DbAdminError> {
        let mut plan = Self::default();
        for (key, desired) in &after.objects {
            let Some((table, column)) = desired.sequence_owner.as_ref() else { continue };
            if before.objects.contains_key(key) {
                continue;
            }
            let mut candidates = before.objects.iter().filter(|(_, object)| {
                object.kind == Kind::Sequence && object.sequence_owner == desired.sequence_owner
            });
            let Some((old_key, old)) = candidates.next() else { continue };
            if candidates.next().is_some() || after.objects.contains_key(old_key)
                || contractions.object(old)
            {
                continue;
            }
            let default_in = |schema: &Schema| {
                schema.tables.get(table)?.columns.iter().find(|entry| &entry.name == column)?.default.clone()
            };
            let (Some(old_default), Some(new_default)) = (default_in(before), default_in(after)) else {
                continue;
            };
            // Both catalogs must show the direct regclass default for the
            // owned sequence, not merely a coincidentally similar name.
            if catalog::serial_rename_defaults(connection, &old.name, &desired.name, table, column).await?
                == Some((old_default, new_default))
            {
                plan.push(8, Subject::object("public", old), Action::Rename, format!(
                    "ALTER SEQUENCE {} RENAME TO {}", qualified("public", &old.name), ident(&desired.name),
                ));
            }
        }
        Ok(plan)
    }

    pub(in super::super) fn include_serial_sequence_renames(&mut self, mut renames: Self) {
        self.steps.append(&mut renames.steps);
        self.sort();
    }

    fn trigger_transition_events<'a>(
        &mut self,
        schemas: impl IntoIterator<Item = (&'a str, &'a Schema)>,
    ) {
        let transitions = self.steps.iter_mut().filter(|step| {
            step.trigger_replacement.as_ref().is_some_and(|options| options.transition != Transition::Keep)
        });
        let mut children = BTreeMap::<_, Vec<_>>::new();
        for (schema, contents) in schemas {
            for (name, table) in &contents.tables {
                if let Some((parent_schema, parent)) =
                    table.partition.as_ref().and_then(|partition| partition.parent.as_ref())
                {
                    children.entry((parent_schema.as_str(), parent.as_str()))
                        .or_default().push((schema, name.as_str()));
                }
            }
        }
        for step in transitions {
            let (Some(table), Some(options)) = (step.event.parent.as_deref(), step.trigger_replacement.as_mut())
            else {
                continue;
            };
            let root = (step.event.schema.as_str(), table);
            let mut queue = vec![root];
            let mut offset = 0;
            while let Some(parent) = queue.get(offset).copied() {
                for &(schema, table) in children.get(&parent).into_iter().flatten() {
                    if (schema, table) != root
                        && options.partitions.insert((schema.to_owned(), table.to_owned()))
                    {
                        queue.push((schema, table));
                    }
                }
                offset += 1;
            }
            let event = |(schema, table), action| {
                Event::new(Subject {
                    schema,
                    object: &step.event.object,
                    parent: Some(table),
                    sender: step.event.sender,
                }, action)
            };
            let descendants = queue.into_iter().skip(1);
            if options.transition == Transition::RemoveClones {
                step.related_events.extend(descendants.rev().map(|one| event(one, Action::Drop)));
                step.related_events.extend([event(root, Action::Drop), event(root, Action::Create)]);
            } else {
                step.related_events.extend(descendants.map(|one| event(one, Action::Create)));
            }
        }
    }

    fn sort(&mut self) {
        self.steps.sort_by_key(|step| step.order);
    }

    pub(super) fn partition_replay(
        mut self,
        depths: &BTreeMap<(String, String), i32>,
    ) -> Result<Vec<(String, String)>, DbAdminError> {
        if !self.blockers.is_empty() {
            return Err(DbAdminError::Plan(self.blockers.join("\n")));
        }
        self.steps.sort_by_key(|step| {
            let depth = match (step.event.sender, step.event.action) {
                (Sender::Structural(Structural::Table), Action::Create) => depths
                    .get(&(step.event.schema.clone(), step.event.object.clone()))
                    .copied()
                    .unwrap_or_default(),
                _ => 0,
            };
            (step.order, depth)
        });
        Ok(self.steps.into_iter().map(|step| (step.event.schema, step.sql)).collect())
    }

    fn compare_schema(
        &mut self,
        schema: &str,
        before: &Schema,
        after: &Schema,
        policy: &Policy,
        enum_changes: &enums::Changes,
    ) {
        let projected;
        let before = if let Some(group) = &enum_changes.replacement
            && group.partition_tables.keys().any(|(namespace, _)| namespace == schema)
        {
            let mut contents = before.clone();
            for ((namespace, name), table) in &group.partition_tables {
                if namespace == schema && let Some(previous) = contents.tables.get_mut(name) {
                    previous.clone_from(table);
                }
            }
            projected = contents;
            &projected
        } else {
            before
        };
        let start = self.steps.len();
        for (name, desired) in &after.enums {
            let type_name = qualified(schema, name);
            let subject = Subject::structural(Structural::Enum, schema, name);
            let previous = before.enums.get(name);
            if let Some(previous) = previous {
                let identity = (schema.to_owned(), name.clone());
                if previous.values != desired.values
                    && !enum_changes
                        .replacement
                        .as_ref()
                        .is_some_and(|group| group.enums.contains(&identity))
                {
                    if let Some(statements) = enum_changes.statements.get(&identity) {
                        for sql in statements {
                            self.push(27, subject, Action::Alter, sql.clone());
                        }
                    } else if let Some(statements) = enums::native_changes(
                        &type_name,
                        &previous.values,
                        &desired.values,
                        &BTreeMap::new(),
                    ) {
                        for sql in statements {
                            self.push(27, subject, Action::Alter, sql);
                        }
                    } else {
                        self.blockers.push(format!(
                            "ENUM evolution requires an explicit mapping: {type_name}"
                        ));
                    }
                }
            } else {
                let values = enums::value_list(&desired.values);
                self.push(
                    26,
                    subject,
                    Action::Create,
                    format!("CREATE TYPE {type_name} AS ENUM ({values})"),
                );
            }
            let previous_comment = if let Some(previous) = previous {
                previous.comment.as_ref()
            } else {
                before.shell_type(name).and_then(|shell| shell.comment.as_ref())
            };
            if let Some(comment) = self.comment_value(previous_comment, desired.comment.as_ref()) {
                self.push(
                    95,
                    subject,
                    Action::Alter,
                    format!("COMMENT ON TYPE {type_name} IS {comment}"),
                );
            }
            if let Some(access) = &desired.access {
                let old_access = previous.and_then(|definition| definition.access.as_ref());
                if old_access != Some(access) {
                    if let Some(statement) = access.statement(&type_name) {
                        if old_access.map(|access| &access.owner) != Some(&access.owner) {
                            self.push(
                                98,
                                subject,
                                Action::Alter,
                                format!("ALTER TYPE {type_name} OWNER TO {}", ident(&access.owner)),
                            );
                        }
                        self.push(98, subject, Action::Alter, statement);
                    } else {
                        self.blockers
                            .push(format!("Invalid privileges for ENUM {type_name}"));
                    }
                }
            }
        }
        for name in before
            .enums
            .keys()
            .filter(|name| !after.enums.contains_key(*name))
        {
            self.remove(
                policy.prune,
                22,
                Subject::structural(Structural::Enum, schema, name),
                format!("DROP TYPE {} RESTRICT", qualified(schema, name)),
            );
        }
        for (name, table) in &after.tables {
            let table_sql = qualified(schema, name);
            if !inheritance::valid(schema, name, table) {
                self.blockers
                    .push(format!("Invalid inheritance declaration: {table_sql}"));
                continue;
            }
            let layout = table.partition.as_ref();
            let parent = layout.and_then(|partition| partition.parent.as_ref());
            let table_kind = table.sql_kind();
            if let Some(column) = table.columns.iter().find(|column| !column.valid_generation()) {
                self.blockers.push(format!(
                    "Invalid generated column definition: {table_sql}.{}",
                    ident(&column.name),
                ));
                continue;
            }
            if let Some(column) = table.columns.iter().find(|column| !column.options.valid(table.foreign.is_some())) {
                self.blockers.push(format!(
                    "Invalid column options for {table_sql}.{}",
                    ident(&column.name),
                ));
                continue;
            }
            if let Some(column) = table.columns.iter().find(|column| {
                column.default_after_objects
                    && (column.default.is_none()
                        || column.generated
                        || !column.identity.is_empty()
                        || table.foreign.is_some()
                        || layout.is_some()
                        || !table.inherits.is_empty())
            }) {
                self.blockers.push(format!(
                    "Invalid deferred default for {table_sql}.{}",
                    ident(&column.name)
                ));
                continue;
            }
            if table.access_method.as_ref().is_some_and(|method| {
                table.foreign.is_some()
                    || !method.valid(layout.is_some_and(|partition| partition.key.is_some()))
            }) {
                self.blockers.push(format!("Invalid table access method: {table_sql}"));
                continue;
            }
            if table.storage_options.as_ref().is_some_and(|options| {
                !options.valid()
                    || table.foreign.is_some()
                    || layout.is_some_and(|partition| partition.key.is_some())
            }) {
                self.blockers.push(format!("Invalid table storage options: {table_sql}"));
                continue;
            }
            if table.tablespace.as_ref().is_some_and(|placement| {
                table.foreign.is_some() || !placement.valid()
            }) {
                self.blockers.push(format!("Invalid table tablespace: {table_sql}"));
                continue;
            }
            if let Some(replica_identity) = &table.replica_identity {
                let previous_identity = before
                    .tables
                    .get(name)
                    .and_then(|previous| previous.replica_identity.as_ref())
                    .unwrap_or(&ReplicaIdentity::Default);
                let replaces_index = if let ReplicaIdentity::Index(index) = replica_identity {
                    replica_index(before, name, index) != replica_index(after, name, index)
                } else {
                    false
                };
                if previous_identity != replica_identity || replaces_index {
                    self.push(
                        77,
                        Subject::structural(Structural::Table, schema, name),
                        Action::Alter,
                        format!(
                            "ALTER TABLE ONLY {table_sql} REPLICA IDENTITY {}",
                            replica_identity.sql()
                        ),
                    );
                }
            }
            self.column_options(schema, name, before.tables.get(name), table);
            if let Some(previous) = before.tables.get(name) {
                let persistence_change = previous.persistence != table.persistence;
                let can_change_persistence = matches!(previous.persistence.as_str(), "p" | "u")
                    && table.foreign.is_none()
                    && layout.is_none_or(|partition| partition.key.is_none());
                if persistence_change && !can_change_persistence
                    || previous.partition != table.partition
                    || previous
                        .foreign
                        .as_ref()
                        .map(|one| (&one.server, &one.wrapper))
                        != table
                            .foreign
                            .as_ref()
                            .map(|one| (&one.server, &one.wrapper))
                    || !matches!(table.persistence.as_str(), "p" | "u")
                {
                    if previous != table {
                        self.blockers.push(format!(
                            "Table definition needs a migration action: {table_sql}"
                        ));
                    }
                    continue;
                }
                if persistence_change {
                    // Become logged before adding references or publication
                    // memberships. Become unlogged after their removals.
                    let (order, mode) = if table.persistence == "p" {
                        (39, "LOGGED")
                    } else {
                        (86, "UNLOGGED")
                    };
                    self.push(
                        order,
                        Subject::structural(Structural::Table, schema, name),
                        Action::Alter,
                        format!("ALTER TABLE ONLY {table_sql} SET {mode}"),
                    );
                }
                if !policy.module_scope
                    && let Some(method) = &table.access_method
                    && previous.access_method.as_ref() != Some(method)
                {
                    self.push(
                        42,
                        Subject::structural(Structural::Table, schema, name),
                        Action::Alter,
                        format!("ALTER TABLE ONLY {table_sql} SET ACCESS METHOD {}", method.sql()),
                    );
                }
                if let Some(options) = &table.storage_options {
                    self.alter_storage_options(
                        Subject::structural(Structural::Table, schema, name),
                        &format!("ALTER TABLE ONLY {table_sql}"),
                        previous.storage_options.as_ref(),
                        options,
                    );
                }
                if let Some(placement) = &table.tablespace
                    && previous.tablespace.as_ref() != Some(placement)
                {
                    self.push(
                        84,
                        Subject::structural(Structural::Table, schema, name),
                        Action::Alter,
                        placement.alter(&format!("ALTER TABLE ONLY {table_sql}")),
                    );
                }
                self.row_security(schema, &table_sql, name, Some(previous), table);
                self.inheritance_links(schema, name, previous, table, policy.prune);
                self.foreign_options(
                    schema,
                    name,
                    &table_sql,
                    previous.foreign.as_ref(),
                    table.foreign.as_ref(),
                    false,
                );
                let defaults = enum_changes
                    .defaults
                    .get(&(schema.to_owned(), name.clone()));
                if let Some(defaults) = defaults {
                    for (column, default) in defaults {
                        let clause = default.as_ref().map_or_else(
                            || "DROP DEFAULT".into(),
                            |expression| format!("SET DEFAULT {expression}"),
                        );
                        let order = if default.is_some()
                            && table.columns.iter().any(|entry| {
                                entry.name == *column && entry.default_after_objects
                            })
                        {
                            DEFAULT_AFTER_OBJECTS_ORDER
                        } else {
                            43
                        };
                        self.push(
                            order,
                            Subject::column(schema, name, column),
                            Action::Alter,
                            format!(
                                "ALTER {table_kind} ONLY {table_sql} ALTER COLUMN {} {clause}",
                                ident(column)
                            ),
                        );
                    }
                }
                if let Some((parent_schema, name)) = parent
                    && parent_schema == schema
                    && match (before.tables.get(name), after.tables.get(name)) {
                        (Some(old), Some(new)) => {
                            old.columns.len() != new.columns.len()
                                || !old.columns.iter().zip(&new.columns).all(|(old, new)| {
                                    old.same_partition_projection(new)
                                })
                        }
                        (None, None) => false,
                        _ => true,
                    }
                {
                    // The parent applies inherited column changes. Validate
                    // the effective child definition after all DDL has run.
                    continue;
                }
                self.compare_table(schema, name, previous, table, policy, defaults);
            } else if let Some(persistence) = match table.persistence.as_str() {
                "p" => Some(""),
                "u" => Some("UNLOGGED "),
                _ => None,
            } {
                let key = layout
                    .and_then(|partition| partition.key.as_ref())
                    .map(|key| format!(" PARTITION BY {key}"))
                    .unwrap_or_default();
                let definition = if let Some((parent_schema, parent_name)) = parent {
                    let Some(bound) = layout.and_then(|partition| partition.bound.as_ref()) else {
                        self.blockers
                            .push(format!("Missing bounds for partition {table_sql}"));
                        continue;
                    };
                    let generated = table
                        .columns
                        .iter()
                        .filter_map(|column| {
                            let expression = column.default.as_deref().filter(|_| column.generated)?;
                            let name = ident(&column.name);
                            Some(format!(
                                "{name} WITH OPTIONS GENERATED ALWAYS AS ({expression}) STORED"
                            ))
                        })
                        .collect::<Vec<_>>();
                    let overrides = if generated.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", generated.join(", "))
                    };
                    format!(
                        "PARTITION OF {}{overrides} {bound}{key}",
                        qualified(parent_schema, parent_name)
                    )
                } else {
                    let mut declarations = table
                        .columns
                        .iter()
                        .filter(|column| column.inheritance.local)
                        .map(Column::creation_definition)
                        .collect::<Vec<_>>();
                    declarations.extend(
                        after
                            .objects
                            .values()
                            .filter(|object| {
                                object.parent.as_deref() == Some(name)
                                    && object.valid()
                                    && inheritance::inline_check(table, object)
                            })
                            .map(|object| {
                                format!("CONSTRAINT {} {}", ident(&object.name), object.definition)
                            }),
                    );
                    let columns = declarations.join(", ");
                    let inherits = inheritance::clause(table);
                    format!("({columns}){inherits}{key}")
                };
                let server = table
                    .foreign
                    .as_ref()
                    .map(|one| format!(" SERVER {}", ident(&one.server)))
                    .unwrap_or_default();
                let options = table
                    .foreign
                    .as_ref()
                    .map(|table| foreign::changes(&foreign::Options::new(), &table.options, true));
                let options = match options.transpose() {
                    Ok(value) => value.unwrap_or_default(),
                    Err(error) => {
                        self.blockers.push(error.to_string());
                        continue;
                    }
                };
                let using = table
                    .access_method
                    .as_ref()
                    .map_or_else(String::new, super::access_method::Selection::clause);
                let storage = table
                    .storage_options
                    .as_ref()
                    .map_or_else(String::new, super::StorageOptions::with_clause);
                let placement = table
                    .tablespace
                    .as_ref()
                    .map_or_else(String::new, super::tablespace::Selection::clause);
                let create = format!(
                    "CREATE {persistence}{table_kind} {table_sql} {definition}{using}{storage}{server}{options}{placement}"
                );
                let create = match &table.tablespace {
                    Some(selection @ super::tablespace::Selection::Default) => {
                        selection.create(&create, parent.is_some().then_some(table_sql.as_str()))
                    }
                    _ => create,
                };
                self.push(
                    40,
                    Subject::structural(Structural::Table, schema, name),
                    Action::Create,
                    create,
                );
                for column in &table.columns {
                    if let Some(default) = column
                        .default
                        .as_ref()
                        .filter(|_| column.default_after_objects)
                    {
                        self.push(
                            DEFAULT_AFTER_OBJECTS_ORDER,
                            Subject::column(schema, name, &column.name),
                            Action::Alter,
                            format!(
                                "ALTER TABLE ONLY {table_sql} ALTER COLUMN {} SET DEFAULT {default}",
                                ident(&column.name)
                            ),
                        );
                    }
                }
                if parent.is_some()
                    && table.access_method == Some(super::access_method::Selection::Default)
                {
                    // A subpartition inherits its parent's configured method during CREATE.
                    self.push(
                        41,
                        Subject::structural(Structural::Table, schema, name),
                        Action::Alter,
                        format!("ALTER TABLE ONLY {table_sql} SET ACCESS METHOD DEFAULT"),
                    );
                }
                self.foreign_options(schema, name, &table_sql, None, table.foreign.as_ref(), true);
                for column in table
                    .columns
                    .iter()
                    .filter(|column| !column.inheritance.local)
                {
                    let subject = Subject::column(schema, name, &column.name);
                    let prefix = format!(
                        "ALTER {table_kind} ONLY {table_sql} ALTER COLUMN {}",
                        ident(&column.name)
                    );
                    if !column.generated {
                        let default = column
                            .default
                            .as_ref()
                            .map(|value| format!("SET DEFAULT {value}"))
                            .unwrap_or_else(|| "DROP DEFAULT".into());
                        self.push(43, subject, Action::Alter, format!("{prefix} {default}"));
                    }
                    if !column.nullable {
                        self.push(44, subject, Action::Alter, format!("{prefix} SET NOT NULL"));
                    }
                }
                if let Some((parent_schema, parent_name)) = parent
                    && parent_schema == schema
                    && let Some(base) = after.tables.get(parent_name)
                {
                    for column in &table.columns {
                        let Some(inherited) = base
                            .columns
                            .iter()
                            .find(|parent| parent.name == column.name)
                        else {
                            continue;
                        };
                        let prefix = format!(
                            "ALTER {table_kind} {table_sql} ALTER COLUMN {}",
                            ident(&column.name)
                        );
                        let subject = Subject::column(schema, name, &column.name);
                        if column.default != inherited.default && !column.generated {
                            let clause = column
                                .default
                                .as_ref()
                                .map(|value| format!("SET DEFAULT {value}"))
                                .unwrap_or_else(|| "DROP DEFAULT".into());
                            self.push(43, subject, Action::Alter, format!("{prefix} {clause}"));
                        }
                        if column.nullable != inherited.nullable {
                            let operation = if column.nullable { "DROP" } else { "SET" };
                            self.push(
                                44,
                                subject,
                                Action::Alter,
                                format!("{prefix} {operation} NOT NULL"),
                            );
                        }
                    }
                }
                self.comments(schema, name, &table_sql, None, table);
                self.row_security(schema, &table_sql, name, None, table);
            } else {
                self.blockers
                    .push(format!("Unsupported table kind: {table_sql}"));
            }
        }
        for (name, previous) in before
            .tables
            .iter()
            .filter(|(name, _)| !after.tables.contains_key(*name))
        {
            let table = qualified(schema, name);
            // DROP TABLE on a partitioned parent can remove its descendants
            // even with RESTRICT. Preserve children outside the DDL scope.
            let drop_sql = if previous.foreign.is_some() {
                format!("DROP FOREIGN TABLE {table} RESTRICT")
            } else {
                format!("DO {}", literal(&format!(
                "BEGIN LOCK TABLE ONLY {table} IN ACCESS EXCLUSIVE MODE;
                 IF EXISTS (SELECT FROM pg_inherits WHERE inhparent = {}::regclass)
                 THEN RAISE EXCEPTION 'Table still has attached child relations' USING ERRCODE = '2BP01'; END IF;
                 DROP TABLE {table} RESTRICT; END", literal(&table)
            )))
            };
            self.remove(
                policy.prune || policy.contractions.is_some_and(|targets| targets.table(name)),
                19,
                Subject::structural(Structural::Table, schema, name),
                drop_sql,
            );
        }

        let rebuilt_views: BTreeSet<_> = after
            .objects
            .iter()
            .filter_map(|(key, desired)| {
                (desired.kind == Kind::MaterializedView
                    && before.objects.get(key).is_some_and(|old| !old.same_definition(desired)))
                .then_some(desired.name.as_str())
            })
            .collect();
        let rebuilt_index = |object: &Object| {
            object.kind == Kind::Index
                && object.parent.as_deref().is_some_and(|parent| rebuilt_views.contains(parent))
        };
        let mut matched = BTreeSet::new();
        for (key, desired) in &after.objects {
            if key != &desired.key() || !desired.valid() {
                self.blockers
                    .push(format!("Invalid DDL definition in {schema}: {key}"));
                continue;
            }
            if desired.kind == Kind::ShellType && after.defines_type(&desired.name) {
                self.blockers.push(format!(
                    "A PostgreSQL shell and a defined type share the same name: {}",
                    qualified(schema, &desired.name),
                ));
                continue;
            }
            if rebuilt_index(desired) {
                // Recreate indexes on the new relation within the same
                // savepoint as the view so retries cannot target the old OID.
                continue;
            }
            let candidate = before.objects.get_key_value(key).or_else(|| {
                if policy.module_scope {
                    return before.model_constraint_alias(after, desired, &matched);
                }
                None
            });
            if let Some((old_key, previous)) = candidate {
                matched.insert(old_key.clone());
                if !previous.same_definition(desired) {
                    if policy.is_range_constructor(schema, desired) {
                        self.blockers.push(format!(
                            "PostgreSQL manages the definition of range constructor {}",
                            qualified(schema, &desired.name),
                        ));
                    } else if desired.kind == Kind::MaterializedView {
                        self.replace_materialized_view(
                            schema, before, after, previous, desired, policy,
                        );
                    } else {
                        let partitioned_trigger = desired.kind == Kind::Trigger
                            && desired.parent.as_deref().is_some_and(|table| {
                                after.tables.get(table).or_else(|| before.tables.get(table))
                                    .and_then(|table| table.partition.as_ref())
                                    .is_some_and(|partition| partition.key.is_some())
                            });
                        self.change_object(schema, previous, desired, policy, partitioned_trigger);
                    }
                } else {
                    self.object_options(schema, desired, Some(previous));
                }
            } else if policy.is_range_constructor(schema, desired) {
                // CREATE RANGE creates its constructors. Replacing them here
                // would detach them from their owning type in pg_depend.
                self.object_options(schema, desired, None);
            } else if !desired.parent.as_ref().is_some_and(|parent| {
                !before.tables.contains_key(parent)
                    && after
                        .tables
                        .get(parent)
                        .is_some_and(|table| inheritance::inline_check(table, desired))
            }) {
                self.create_object(schema, desired, policy);
                // In-place definition preserves any comment on the shell's OID.
                // Clear it when the target explicitly manages the type metadata.
                if before.shell_type(&desired.name).is_some_and(|shell| shell.comment.is_some())
                    && desired.type_access.as_ref().is_some_and(|access| access.comment().is_none())
                {
                    let name = qualified(schema, &desired.name);
                    let kind = if desired.kind == Kind::Domain { "DOMAIN" } else { "TYPE" };
                    self.push(83, Subject::object(schema, desired), Action::Alter,
                        format!("COMMENT ON {kind} {name} IS NULL"));
                }
            }
        }
        for (key, actual) in &before.objects {
            // PostgreSQL uses the existing shell's OID when defining a type.
            if actual.kind == Kind::ShellType && after.defines_type(&actual.name) {
                continue;
            }
            if !matched.contains(key) && !rebuilt_index(actual)
                && !policy.is_range_constructor(schema, actual)
            {
                // Unmanaged attachments can belong to a local extension. Only a
                // declared retirement transfers ownership to the synchronizer.
                if !policy.module_scope || policy.contractions.is_some_and(|c| c.object(actual)) {
                    self.drop_object(schema, actual, policy);
                } else if actual.sequence_owner.is_some() && after.objects.values().any(|wanted| {
                    wanted.kind == Kind::Sequence && wanted.sequence_owner == actual.sequence_owner
                }) {
                    // Switching counters without proving the alias can reuse IDs.
                    self.blockers.push(format!("Ambiguous serial sequence ownership: {schema}.{}", actual.name));
                }
            }
        }
        self.relation_access(schema, before, after, start, &rebuilt_views);
    }

    fn relation_access(
        &mut self,
        schema: &str,
        before: &Schema,
        after: &Schema,
        start: usize,
        rebuilt_views: &BTreeSet<&str>,
    ) {
        use super::relation_access::{self, Relation};
        if after.relation_access.is_empty() && rebuilt_views.is_empty() {
            return;
        }
        let declared = relation_access::declared(&after.tables, &after.objects);
        let created: BTreeSet<_> = self.steps[start..]
            .iter()
            .filter_map(|step| {
                (step.event.action == Action::Create
                    && matches!(
                        step.event.sender,
                        Sender::Structural(Structural::Table)
                            | Sender::Object(Kind::View | Kind::MaterializedView | Kind::Sequence)
                    ))
                .then(|| step.event.object.clone())
            })
            .collect();
        let preserved = before.relation_access.iter().filter(|(name, _)| {
            rebuilt_views.contains(name.as_str()) && !after.relation_access.contains_key(*name)
        });
        for (name, access) in after.relation_access.iter().chain(preserved) {
            if declared.get(name.as_str()) != Some(&access.relation) {
                self.blockers.push(format!(
                    "Invalid relation privileges for {}",
                    qualified(schema, name)
                ));
                continue;
            }
            let previous = before
                .relation_access
                .get(name)
                .filter(|_| !created.contains(name));
            let sender = match access.relation {
                Relation::Table | Relation::ForeignTable => Sender::Structural(Structural::Table),
                Relation::View => Sender::Object(Kind::View),
                Relation::MaterializedView => Sender::Object(Kind::MaterializedView),
                Relation::Sequence => Sender::Object(Kind::Sequence),
            };
            let subject = Subject {
                schema,
                object: name,
                parent: None,
                sender,
            };
            match access.statements(schema, name, previous) {
                Ok(statements) => {
                    for (order, sql) in statements {
                        self.push(order, subject, Action::Alter, sql);
                    }
                }
                Err(error) => self.blockers.push(error.to_string()),
            }
        }
    }

    fn column_options(&mut self, schema: &str, name: &str, old: Option<&Table>, new: &Table) {
        let before: BTreeMap<_, _> = old.into_iter().flat_map(|table| &table.columns)
            .map(|column| (column.name.as_str(), column))
            .collect();
        let table_sql = qualified(schema, name);
        for column in &new.columns {
            let previous = before.get(column.name.as_str()).copied();
            let type_changed = previous.is_some_and(|old| {
                old.data_type != column.data_type || old.collation != column.collation
            });
            let clauses = column.options.alterations(
                previous.map(|old| &old.options),
                type_changed,
                new.foreign.is_some(),
            );
            for clause in clauses {
                // Complete table and column creation (including deferred
                // partitions) before updating any inherited storage defaults.
                self.push(
                    89,
                    Subject::column(schema, name, &column.name),
                    Action::Alter,
                    format!("ALTER {} ONLY {table_sql} ALTER COLUMN {} {clause}", new.sql_kind(), ident(&column.name)),
                );
            }
        }
    }

    fn compare_table(
        &mut self,
        schema: &str,
        name: &str,
        old: &Table,
        new: &Table,
        policy: &Policy,
        enum_defaults: Option<&enums::ColumnDefaults>,
    ) {
        let table_sql = qualified(schema, name);
        let table_kind = new.sql_kind();
        let before: BTreeMap<_, _> = old
            .columns
            .iter()
            .map(|column| (&column.name, column))
            .collect();
        let wanted: BTreeSet<_> = new.columns.iter().map(|column| &column.name).collect();
        for column in &new.columns {
            let column_sql = ident(&column.name);
            let subject = Subject::column(schema, name, &column.name);
            let Some(previous) = before.get(&column.name) else {
                if !column.inheritance.local {
                    // This column is created by the parent ALTER.
                    continue;
                }
                if !column.nullable && column.default.is_none() && column.identity.is_empty() {
                    let mut staged = column.clone();
                    staged.nullable = true;
                    self.push(
                        40,
                        subject,
                        Action::Create,
                        format!(
                            "ALTER {table_kind} {table_sql} ADD COLUMN {}",
                            staged.definition()
                        ),
                    );
                    self.push(
                        91,
                        subject,
                        Action::Alter,
                        format!(
                            "ALTER {table_kind} {table_sql} ALTER COLUMN {column_sql} SET NOT NULL"
                        ),
                    );
                } else {
                    self.push(
                        if column.default_after_objects {
                            DEFAULT_AFTER_OBJECTS_ORDER
                        } else {
                            40
                        },
                        subject,
                        Action::Create,
                        format!(
                            "ALTER {table_kind} {table_sql} ADD COLUMN {}",
                            column.definition()
                        ),
                    );
                }
                continue;
            };
            let prefix = format!("ALTER {table_kind} {table_sql} ALTER COLUMN {column_sql}");
            let local_prefix =
                format!("ALTER {table_kind} ONLY {table_sql} ALTER COLUMN {column_sql}");
            let change_type = column.inheritance.parents == 0
                && (previous.data_type != column.data_type
                    || previous.collation != column.collation);
            if !previous.generated && column.generated {
                self.blockers.push(format!(
                    "Converting a regular column to a generated column requires an explicit migration: {table_sql}.{column_sql}"
                ));
                continue;
            }
            if previous.identity != column.identity
                || (change_type && (!policy.prune || !column.identity.is_empty()))
            {
                self.blockers.push(format!(
                    "Column definition needs a migration action: {table_sql}.{column_sql}"
                ));
                continue;
            }
            let drop_generation = previous.generated && !column.generated;
            if drop_generation {
                let inherited = previous.inheritance.parents > 0
                    || old
                        .partition
                        .as_ref()
                        .is_some_and(|partition| partition.parent.is_some());
                // Parents remove the generation from their descendants too.
                // Compare children independently to authorize that scope and
                // give them a chance to declare a distinct ordinary default.
                let drop = format!("{prefix} DROP EXPRESSION");
                if inherited {
                    // PostgreSQL refuses DROP EXPRESSION IF EXISTS directly on
                    // an inherited column, even after its parent removed it.
                    let relation = literal(&table_sql);
                    let column_name = literal(&column.name);
                    let body = format!("BEGIN
                        IF EXISTS (SELECT FROM pg_catalog.pg_attribute
                            WHERE attrelid = {relation}::regclass AND attname = {column_name}
                                AND attgenerated <> '')
                        THEN {drop}; END IF;
                    END");
                    self.push(
                        DROP_INHERITED_GENERATION_ORDER,
                        subject,
                        Action::Alter,
                        format!("DO {}", literal(&body)),
                    );
                } else {
                    self.push(
                        DROP_GENERATION_ORDER,
                        subject,
                        Action::Alter,
                        format!("{drop} IF EXISTS"),
                    );
                }
            }
            if column.generated
                && let Some(expression) = column
                    .default
                    .as_ref()
                    .filter(|_| previous.default != column.default)
            {
                // PostgreSQL 17 must rewrite an indexed generated column's
                // expression in a separate ALTER from its data type change.
                self.push(
                    56,
                    subject,
                    Action::Alter,
                    format!("{local_prefix} SET EXPRESSION AS ({expression})"),
                );
            }
            if previous.identity_sequence != column.identity_sequence {
                match (&previous.identity_sequence, &column.identity_sequence) {
                    (Some(old), Some(new)) if old.name == new.name => {
                        self.push(
                            46,
                            Subject {
                                schema,
                                object: &new.name,
                                parent: Some(name),
                                sender: super::event::Sender::Object(Kind::Sequence),
                            },
                            Action::Alter,
                            format!(
                                "ALTER SEQUENCE {} {}",
                                qualified(schema, &new.name),
                                new.settings()
                            ),
                        );
                    }
                    _ => self.blockers.push(format!(
                        "Identity sequence needs a migration action: {table_sql}.{column_sql}"
                    )),
                }
            }
            if change_type && !previous.generated && previous.default.is_some() {
                self.push(41, subject, Action::Alter, format!("{prefix} DROP DEFAULT"));
            }
            if change_type {
                let prefix = if column.generated { &local_prefix } else { &prefix };
                let collation = column
                    .collation
                    .as_ref()
                    .map(|value| format!(" COLLATE {value}"))
                    .unwrap_or_default();
                self.push(
                    42,
                    subject,
                    Action::Alter,
                    format!("{prefix} TYPE {}{collation}", column.data_type),
                );
            }
            if previous.nullable != column.nullable {
                let operation = if column.nullable { "DROP" } else { "SET" };
                let order = if column.nullable { 44 } else { 91 };
                self.push(
                    order,
                    subject,
                    Action::Alter,
                    format!("{prefix} {operation} NOT NULL"),
                );
            }
            if !column.generated
                && (drop_generation || change_type || previous.default != column.default)
                && !enum_defaults.is_some_and(|defaults| defaults.contains_key(&column.name))
            {
                if let Some(default) = &column.default {
                    let prefix = if drop_generation { &local_prefix } else { &prefix };
                    self.push(
                        if column.default_after_objects {
                            DEFAULT_AFTER_OBJECTS_ORDER
                        } else {
                            43
                        },
                        subject,
                        Action::Alter,
                        format!("{prefix} SET DEFAULT {default}"),
                    );
                } else if !change_type && !drop_generation {
                    self.push(43, subject, Action::Alter, format!("{prefix} DROP DEFAULT"));
                }
            }
        }
        for (column, previous) in before.iter().filter(|(name, _)| !wanted.contains(*name)) {
            if !previous.inheritance.local {
                // PostgreSQL removes the inherited column with its last parent declaration.
                continue;
            }
            let retiring = policy.contractions.is_some_and(|targets| targets.column(name, column));
            if policy.module_scope && !retiring {
                continue;
            }
            self.remove(
                policy.prune || retiring,
                18,
                Subject::column(schema, name, column),
                format!(
                    "ALTER {table_kind} {table_sql} DROP COLUMN {}",
                    ident(column)
                ),
            );
        }
        self.comments(schema, name, &table_sql, Some(old), new);
    }

    fn inheritance_links(
        &mut self,
        schema: &str,
        name: &str,
        old: &Table,
        new: &Table,
        prune: bool,
    ) {
        if old.inherits == new.inherits {
            return;
        }
        let mut retained = 0;
        for parent in &old.inherits {
            if new.inherits.get(retained) == Some(parent) {
                retained += 1;
            }
        }
        let table = qualified(schema, name);
        let kind = new.sql_kind();
        let subject = Subject::structural(Structural::Table, schema, name);
        for (parent_schema, parent_name) in old
            .inherits
            .iter()
            .filter(|parent| !new.inherits[..retained].contains(parent))
        {
            let parent = qualified(parent_schema, parent_name);
            self.remove(
                prune,
                17,
                subject,
                format!("ALTER {kind} {table} NO INHERIT {parent}"),
            );
        }
        for (parent_schema, parent_name) in &new.inherits[retained..] {
            let parent = qualified(parent_schema, parent_name);
            self.push(
                66,
                subject,
                Action::Alter,
                format!("ALTER {kind} {table} INHERIT {parent}"),
            );
        }
    }

    fn comment_value(&self, previous: Option<&String>, desired: Option<&String>) -> Option<String> {
        (previous != desired && (desired.is_some() || !self.preserve_unspecified_comments))
            .then(|| desired.map_or_else(|| "NULL".into(), |text| literal(text)))
    }

    fn comments(
        &mut self,
        schema: &str,
        name: &str,
        table_sql: &str,
        old: Option<&Table>,
        new: &Table,
    ) {
        let previous = old.and_then(|table| table.comment.as_ref());
        if let Some(value) = self.comment_value(previous, new.comment.as_ref()) {
            self.push(
                95,
                Subject::structural(Structural::Table, schema, name),
                Action::Alter,
                format!("COMMENT ON {} {table_sql} IS {value}", new.sql_kind()),
            );
        }
        for column in &new.columns {
            let previous = old
                .and_then(|table| table.columns.iter().find(|c| c.name == column.name))
                .and_then(|column| column.comment.as_ref());
            if let Some(value) = self.comment_value(previous, column.comment.as_ref()) {
                self.push(
                    95,
                    Subject::column(schema, name, &column.name),
                    Action::Alter,
                    format!(
                        "COMMENT ON COLUMN {table_sql}.{} IS {value}",
                        ident(&column.name)
                    ),
                );
            }
        }
    }

    fn foreign_options(
        &mut self,
        schema: &str,
        name: &str,
        table_sql: &str,
        old: Option<&foreign::ForeignTable>,
        new: Option<&foreign::ForeignTable>,
        creating: bool,
    ) {
        let Some(new) = new else { return };
        let empty = foreign::Options::new();
        if !creating {
            match foreign::changes(old.map_or(&empty, |one| &one.options), &new.options, false) {
                Ok(options) if !options.is_empty() => self.push(
                    48,
                    Subject::structural(Structural::Table, schema, name),
                    Action::Alter,
                    format!("ALTER FOREIGN TABLE {table_sql}{options}"),
                ),
                Ok(_) => {}
                Err(error) => self.blockers.push(error.to_string()),
            }
        }
        let column_names: BTreeSet<_> = old
            .into_iter()
            .flat_map(|one| one.column_options.keys())
            .chain(new.column_options.keys())
            .collect();
        for column in column_names {
            let previous = old
                .and_then(|one| one.column_options.get(column))
                .unwrap_or(&empty);
            let desired = new.column_options.get(column).unwrap_or(&empty);
            match foreign::changes(previous, desired, false) {
                Ok(options) if !options.is_empty() => self.push(
                    48,
                    Subject::column(schema, name, column),
                    Action::Alter,
                    format!(
                        "ALTER FOREIGN TABLE {table_sql} ALTER COLUMN {}{options}",
                        ident(column)
                    ),
                ),
                Ok(_) => {}
                Err(error) => self.blockers.push(error.to_string()),
            }
        }
    }

    fn row_security(
        &mut self,
        schema: &str,
        table_sql: &str,
        name: &str,
        before: Option<&Table>,
        after: &Table,
    ) {
        if after.row_security.preserve {
            if after.row_security.enabled || after.row_security.forced {
                self.blockers.push(format!(
                    "Cannot set and preserve row-level security on {table_sql}"
                ));
            }
            return;
        }
        let subject = Subject::structural(Structural::Table, schema, name);
        if before.is_some_and(|table| table.row_security.enabled) != after.row_security.enabled {
            let (action, keyword) = if after.row_security.enabled {
                (Action::Enable, "ENABLE")
            } else {
                (Action::Disable, "DISABLE")
            };
            self.push(
                87,
                subject,
                action,
                format!("ALTER TABLE {table_sql} {keyword} ROW LEVEL SECURITY"),
            );
        }
        if before.is_some_and(|table| table.row_security.forced) != after.row_security.forced {
            let keyword = if after.row_security.forced {
                "FORCE"
            } else {
                "NO FORCE"
            };
            self.push(
                88,
                subject,
                Action::Alter,
                format!("ALTER TABLE {table_sql} {keyword} ROW LEVEL SECURITY"),
            );
        }
    }

    fn change_object(
        &mut self,
        schema: &str,
        old: &Object,
        new: &Object,
        policy: &Policy,
        partitioned_trigger: bool,
    ) {
        match new.kind {
            Kind::CompositeType => {
                let name = qualified(schema, &new.name);
                let change = match super::composite::change(
                    &name,
                    &old.definition,
                    &new.definition,
                    policy.prune,
                ) {
                    Ok(change) => change,
                    Err(reason) => {
                        self.blockers.push(format!("Composite type {name}: {reason}"));
                        return;
                    }
                };
                if let Some(sql) = change.sql {
                    self.push(
                        super::base_type::DERIVED_ORDER,
                        Subject::object(schema, new),
                        Action::Alter,
                        sql,
                    );
                }
                let mut previous = old.clone();
                if let Some(access) = &mut previous.type_access {
                    access.remove_attribute_comments(&change.removed);
                }
                self.object_options(schema, new, Some(&previous));
            }
            Kind::Domain => {
                let name = qualified(schema, &new.name);
                let change = match super::domain::change(&name, &old.definition, &new.definition) {
                    Ok(change) => change,
                    Err(reason) => {
                        self.blockers.push(format!("Domain {name}: {reason}"));
                        return;
                    }
                };
                if let Some(sql) = change.sql {
                    self.push(
                        super::base_type::DERIVED_ORDER,
                        Subject::object(schema, new),
                        Action::Alter,
                        sql,
                    );
                }
                let mut previous = old.clone();
                if let Some(access) = &mut previous.type_access {
                    access.project_domain_comments(&change.surviving_comments);
                }
                if new.type_access.is_some() {
                    self.object_options(schema, new, Some(&previous));
                } else {
                    let mut desired = new.clone();
                    desired.type_access.clone_from(&old.type_access);
                    if let Some(access) = &mut desired.type_access {
                        access.project_domain_comments(&change.desired_comments);
                    }
                    self.object_options(schema, &desired, Some(&previous));
                }
            }
            Kind::BaseType => {
                let name = qualified(schema, &new.name);
                if let Some(sql) = old.base_type.as_ref().zip(new.base_type.as_ref())
                    .and_then(|(old, current)| current.alter(old, &name))
                {
                    self.push(super::base_type::INSTALL_ORDER, Subject::object(schema, new), Action::Alter, sql);
                    self.object_options(schema, new, Some(old));
                } else {
                    self.blockers.push(format!("Changing the physical definition of base type {name} requires an explicit migration"));
                }
            }
            Kind::Collation => self.blockers.push(format!(
                "Changing a collation definition needs a migration action: {}",
                qualified(schema, &new.name)
            )),
            Kind::Rule => {
                let definition = new.definition.trim_start();
                let sql = if definition
                    .get(..12)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("CREATE RULE "))
                {
                    format!("CREATE OR REPLACE RULE {}", &definition[12..])
                } else {
                    definition.into()
                };
                self.push(79, Subject::object(schema, new), Action::Alter, sql);
            }
            Kind::Trigger
                if let Some(definition) = ordinary_trigger_definition(&new.definition)
                    && let Some(previous) = ordinary_trigger_definition(&old.definition) =>
            {
                let Some(table) = new.parent.as_deref() else {
                    self.blockers.push(format!("Missing trigger table: {schema}.{}", new.name));
                    return;
                };
                let sql = format!("CREATE OR REPLACE TRIGGER {definition}");
                let Some(target) = trigger_target(&sql) else {
                    self.blockers.push(format!(
                        "Could not read the SQL definition of trigger {}.{}",
                        qualified(schema, table), ident(&new.name),
                    ));
                    return;
                };
                let transition = if partitioned_trigger {
                    let Some(previous) = trigger_target(&format!("CREATE OR REPLACE TRIGGER {previous}"))
                    else {
                        self.blockers.push(format!("Could not read the previous definition of trigger {}", new.name));
                        return;
                    };
                    Transition::between(previous.row, target.row)
                } else {
                    Transition::Keep
                };
                let sql = if transition == Transition::RemoveClones {
                    if !policy.prune {
                        self.blockers.push(format!(
                            "Changing partition trigger {}.{} to statement granularity requires explicit removal authorization (--prune)",
                            qualified(schema, table), ident(&new.name),
                        ));
                        return;
                    }
                    let drop = format!("DROP TRIGGER {} ON {} RESTRICT", ident(&new.name), qualified(schema, table));
                    format!(
                        "DO {}",
                        literal(&format!("BEGIN EXECUTE {}; EXECUTE {}; END", literal(&drop), literal(&sql))),
                    )
                } else {
                    sql
                };
                let Ok(mode) = TriggerMode::from_code(new.trigger_mode.as_deref().unwrap_or_default()) else {
                    self.blockers.push(format!("Invalid trigger mode: {}", new.name));
                    return;
                };
                self.push(
                    80,
                    Subject::object(schema, new),
                    Action::Alter,
                    sql,
                );
                self.steps.last_mut().unwrap().trigger_replacement = Some(ReplacementOptions {
                    target, mode, transition, partitions: BTreeSet::new(),
                });
                // A same-level replacement resets the native root mode to O.
                // Changes of firing level restore the new mode in the guarded DDL step.
                let mut replaced = old.clone();
                replaced.trigger_mode = if transition == Transition::Keep {
                    None
                } else {
                    new.trigger_mode.clone()
                };
                self.object_options(schema, new, Some(&replaced));
            }
            Kind::Policy => {
                let Some(table) = new.parent.as_deref() else {
                    self.blockers.push(format!("Missing policy table: {schema}.{}", new.name));
                    return;
                };
                let table = qualified(schema, table);
                if let Some(sql) = super::policy::alter(&table, &new.name, &old.definition, &new.definition) {
                    self.push(81, Subject::object(schema, new), Action::Alter, sql);
                    self.object_options(schema, new, Some(old));
                } else if policy.module_scope {
                    let sql = super::policy::replace_owned(&table, &new.name, &new.definition);
                    self.push(81, Subject::object(schema, new), Action::Alter, sql);
                    self.object_options(schema, new, Some(old));
                } else {
                    self.drop_object(schema, old, policy);
                    let mut replacement = new.clone();
                    if replacement.comment.is_none() {
                        replacement.comment.clone_from(&old.comment);
                    }
                    self.create_object(schema, &replacement, policy);
                }
            }
            Kind::CheckConstraint | Kind::RefConstraint
                if old.definition.strip_suffix(" NOT VALID") == Some(new.definition.as_str()) =>
            {
                let Some(table) = new.parent.as_deref() else {
                    self.blockers.push(format!("Missing constraint table: {schema}.{}", new.name));
                    return;
                };
                // Validate the existing constraint after any declared data backfill.
                // Replacement can discard its identity, comments and inherited links.
                self.push(
                    VALIDATE_CONSTRAINT_ORDER,
                    Subject::object(schema, new),
                    Action::Alter,
                    format!("ALTER TABLE {} VALIDATE CONSTRAINT {}", qualified(schema, table), ident(&new.name)),
                );
            }
            Kind::CheckConstraint
                if policy.prune || !new.definition.to_ascii_uppercase().ends_with("NOT VALID") =>
            {
                let Some(table) = new.parent.as_ref() else {
                    self.blockers
                        .push(format!("Missing constraint table: {schema}.{}", new.name));
                    return;
                };
                let table = qualified(schema, table);
                let constraint = ident(&new.name);
                let temporary = ident(&format!("dbadmin_check_{}", Uuid::new_v4().simple()));
                let subject = Subject::object(schema, new);
                // Adding the target CHECK validates existing rows while the
                // previous one still applies. Any error rolls back the swap.
                self.push(
                    62,
                    subject,
                    Action::Alter,
                    format!(
                        "ALTER TABLE {table} ADD CONSTRAINT {temporary} {}",
                        new.definition
                    ),
                );
                self.push(
                    63,
                    subject,
                    Action::Alter,
                    format!("ALTER TABLE {table} DROP CONSTRAINT {constraint}"),
                );
                self.push(
                    64,
                    subject,
                    Action::Alter,
                    format!("ALTER TABLE {table} RENAME CONSTRAINT {temporary} TO {constraint}"),
                );
            }
            Kind::Extension => self.push(
                26,
                Subject::object(schema, new),
                Action::Alter,
                format!(
                    "ALTER EXTENSION {} UPDATE TO {}",
                    ident(&new.name),
                    literal(&new.definition)
                ),
            ),
            Kind::Sequence => {
                self.push(
                    31,
                    Subject::object(schema, new),
                    Action::Alter,
                    format!(
                        "ALTER SEQUENCE {} {}",
                        qualified(schema, &new.name),
                        new.definition
                    ),
                );
                self.object_options(schema, new, Some(old));
            }
            Kind::View => {
                let options = super::ViewMetadata::creation_clause(new.view_metadata.as_ref(), old.view_metadata.as_ref());
                self.push(
                    58,
                    Subject::object(schema, new),
                    Action::Alter,
                    format!(
                        "CREATE OR REPLACE VIEW {}{options} AS {}",
                        qualified(schema, &new.name),
                        new.definition
                    ),
                );
                self.view_metadata(schema, new, Some(old), false);
            }
            Kind::Function | Kind::Procedure => {
                self.push(
                    policy.routine_order(schema, new),
                    Subject::object(schema, new),
                    Action::Alter,
                    new.definition.clone(),
                );
                self.routine_access(schema, new, Some(old));
            }
            Kind::Aggregate => {
                let signature = &new.definition.trim_start()["CREATE AGGREGATE ".len()..];
                self.push(
                    55,
                    Subject::object(schema, new),
                    Action::Alter,
                    format!("CREATE OR REPLACE AGGREGATE {signature}"),
                );
                self.object_options(schema, new, Some(old));
            }
            Kind::Conversion => {
                self.drop_object(schema, old, policy);
                let mut replacement = new.clone();
                if replacement.owner.is_none() {
                    replacement.owner = old.owner.clone();
                }
                self.create_object(schema, &replacement, policy);
            }
            _ => self.recreate_object(schema, old, new, policy),
        }
    }

    fn recreate_object(&mut self, schema: &str, old: &Object, new: &Object, policy: &Policy) {
        self.drop_object(schema, old, policy);
        if new.tablespace.is_none() && old.tablespace.is_some() {
            let mut replacement = new.clone();
            replacement.tablespace = old.tablespace.clone();
            self.create_object(schema, &replacement, policy);
        } else {
            self.create_object(schema, new, policy);
        }
    }

    fn create_object(&mut self, schema: &str, object: &Object, policy: &Policy) {
        let name = qualified(schema, &object.name);
        let d = &object.definition;
        let (order, sql) = match object.kind {
            Kind::Policy => {
                let Some(table) = object.parent.as_deref() else {
                    self.blockers.push(format!("Missing policy table: {name}"));
                    return;
                };
                (
                    81,
                    format!(
                        "CREATE POLICY {} ON {} {d}",
                        ident(&object.name),
                        qualified(schema, table)
                    ),
                )
            }
            Kind::Rule => (79, d.clone()),
            Kind::Extension => (
                26,
                format!(
                    "CREATE EXTENSION {} WITH SCHEMA {} VERSION {}",
                    ident(&object.name),
                    ident(schema),
                    literal(d)
                ),
            ),
            Kind::ShellType => (super::base_type::SHELL_ORDER, format!("CREATE TYPE {name}")),
            Kind::BaseType => {
                let Some(definition) = &object.base_type else {
                    self.blockers.push(format!("Missing base type definition: {name}"));
                    return;
                };
                self.push(super::base_type::SHELL_ORDER, Subject::object(schema, object), Action::Create,
                    super::base_type::shell(schema, &object.name));
                if definition.has_element() {
                    self.base_type_elements.insert((schema.to_owned(), object.name.clone()));
                }
                (super::base_type::INSTALL_ORDER, definition.create(&name))
            }
            Kind::Domain => (super::base_type::DERIVED_ORDER, super::domain::create(&name, d)),
            Kind::CompositeType => (super::base_type::DERIVED_ORDER, format!("CREATE TYPE {name} AS {d}")),
            Kind::RangeType => {
                if object.range_dependencies.as_ref().is_some_and(super::base_type::RangeDependencies::needs_shell) {
                    self.push(super::base_type::SHELL_ORDER, Subject::object(schema, object), Action::Create,
                        super::base_type::shell(schema, &object.name));
                }
                (super::base_type::DERIVED_ORDER, format!("CREATE TYPE {name} AS RANGE {d}"))
            }
            Kind::Collation => (26, format!("CREATE COLLATION {name} {d}")),
            Kind::ExtendedStatistics => (73, d.clone()),
            Kind::Sequence => (30, format!("CREATE SEQUENCE {name} {d}")),
            Kind::View => {
                let options = super::ViewMetadata::creation_clause(object.view_metadata.as_ref(), None);
                (58, format!("CREATE VIEW {name}{options} AS {d}"))
            }
            Kind::MaterializedView => {
                let query = d.trim_end().trim_end_matches(';');
                let using = object
                    .access_method
                    .as_deref()
                    .map_or_else(String::new, super::access_method::using);
                let storage = object
                    .storage_options
                    .as_ref()
                    .map_or_else(String::new, super::StorageOptions::with_clause);
                let populate = if object.materialized_unpopulated {
                    " WITH NO DATA"
                } else {
                    ""
                };
                let create = format!(
                    "CREATE MATERIALIZED VIEW {name}{using}{storage} AS {query}{populate}"
                );
                let sql = if object
                    .storage_options
                    .as_ref()
                    .is_some_and(super::StorageOptions::requires_toast)
                {
                    // PostgreSQL silently ignores toast.* options when no column can be toasted.
                    let block = format!(
                        "BEGIN EXECUTE {};
                         IF NOT EXISTS (SELECT FROM pg_catalog.pg_class WHERE oid = {}::pg_catalog.regclass AND reltoastrelid <> 0)
                         THEN RAISE EXCEPTION 'Materialized view storage options require a TOAST relation' USING ERRCODE = '22023';
                         END IF; END",
                        literal(&create),
                        literal(&name),
                    );
                    format!("DO {}", literal(&block))
                } else {
                    create
                };
                (58, sql)
            }
            Kind::Function | Kind::Procedure => (policy.routine_order(schema, object), d.clone()),
            Kind::Aggregate => (55, d.clone()),
            Kind::Conversion => {
                let Some((is_default, body)) = super::conversion::definition_parts(d) else {
                    self.blockers.push(format!("Invalid conversion {name}"));
                    return;
                };
                let default = if is_default { "DEFAULT " } else { "" };
                (56, format!("CREATE {default}CONVERSION {name} {body}"))
            }
            Kind::TextSearchParser | Kind::TextSearchTemplate |
            Kind::TextSearchDictionary | Kind::TextSearchConfiguration => {
                let Some(create) = super::text_search::creation(&name, object) else {
                    self.blockers.push(format!("Invalid text search object {name}"));
                    return;
                };
                create
            }
            Kind::Index => (70, d.clone()),
            Kind::Trigger => (80, d.clone()),
            _ if object.is_constraint() => {
                let Some(table) = object.parent.as_deref() else {
                    self.blockers
                        .push(format!("Missing constraint table: {name}"));
                    return;
                };
                let order = if object.kind == Kind::RefConstraint {
                    75
                } else {
                    65
                };
                (
                    order,
                    format!(
                        "ALTER TABLE {} ADD CONSTRAINT {} {d}",
                        qualified(schema, table),
                        ident(&object.name)
                    ),
                )
            }
            _ => unreachable!(),
        };
        let sql = if let Some(placement) = &object.tablespace {
            // Index and constraint deparsers omit TABLESPACE. Defaulting the
            // native creation keeps predicates and constraint syntax intact.
            placement.create(&sql, None)
        } else {
            sql
        };
        self.push(order, Subject::object(schema, object), Action::Create, sql);
        self.object_options(schema, object, None);
    }

    fn alter_storage_options(
        &mut self,
        subject: Subject<'_>,
        prefix: &str,
        previous: Option<&super::StorageOptions>,
        target: &super::StorageOptions,
    ) {
        for clause in target.alterations(previous) {
            self.push(84, subject, Action::Alter, format!("{prefix} {clause}"));
        }
    }

    fn partition_index_tablespaces(&mut self, before: &Ddl, after: &Ddl) {
        let mut rebuilt = BTreeMap::<String, BTreeSet<String>>::new();
        for step in &self.steps {
            if step.event.action == Action::Create
                && matches!(step.event.sender, Sender::Object(kind) if kind.is_indexed())
            {
                rebuilt
                    .entry(step.event.schema.clone())
                    .or_default()
                    .insert(step.event.object.clone());
            }
        }
        let is_rebuilt = |placement: &super::tablespace::PartitionIndex| {
            rebuilt
                .get(&placement.root_schema)
                .is_some_and(|indexes| indexes.contains(&placement.root_index))
        };
        for (schema, contents) in &after.schemas {
            for (name, table) in &contents.tables {
                let relation = qualified(schema, name);
                let previous = before.schemas.get(schema)
                    .and_then(|current| current.tables.get(name))
                    .map_or_else(BTreeMap::new, |table| {
                        table.partition_index_tablespaces.iter().map(|one| (one.key(), one)).collect()
                    });
                let desired: BTreeMap<_, _> = table.partition_index_tablespaces.iter()
                    .map(|one| (one.key(), one)).collect();
                if desired.len() != table.partition_index_tablespaces.len()
                    || desired.values().any(|placement| !placement.valid())
                    || !desired.is_empty()
                        && !table.partition.as_ref().is_some_and(|partition| partition.parent.is_some())
                {
                    self.blockers.push(format!("Invalid partition index tablespaces: {relation}"));
                    continue;
                }
                let changed = desired.iter().filter(|(key, placement)| {
                    previous.get(key) != Some(placement) || is_rebuilt(placement)
                }).map(|(_, placement)| *placement);
                // A legacy target can omit placements. Creating a replacement
                // root index must still preserve the selected partitions' settings.
                let preserved = previous.iter().filter(|(key, placement)| {
                    !desired.contains_key(key) && is_rebuilt(placement)
                }).map(|(_, placement)| *placement);
                for placement in changed.chain(preserved) {
                    self.push(
                        82,
                        Subject {
                            schema,
                            object: &placement.root_index,
                            parent: Some(name),
                            sender: Sender::Object(Kind::Index),
                        },
                        Action::Alter,
                        placement.alter(&relation),
                    );
                }
            }
        }
    }

    fn protect_incomplete_partition_index_drops(&mut self, before: &Ddl) {
        if !self.blockers.is_empty() {
            return;
        }
        self.blockers.extend(self.steps.iter().filter_map(|step| {
            let event = &step.event;
            (event.action == Action::Drop
                && before.schemas.get(&event.schema).is_some_and(|schema| {
                    schema.incomplete_partition_indexes.get(&event.object).is_some_and(|node| {
                        event.sender == Sender::Object(node.object_kind())
                    })
                }))
            .then(|| {
                format!(
                    "Replacing incomplete partition index {} requires an explicit migration",
                    qualified(&event.schema, &event.object),
                )
            })
        }));
    }

    pub(super) fn defer_partition_index_creation(
        &mut self,
        schema: &str,
        object: &Object,
        partitions: &[String],
    ) {
        if partitions.is_empty() {
            return;
        }
        let Some(step) = self.steps.iter_mut().find(|step| {
            step.event.schema == schema && step.event.object == object.name
                && step.event.sender == Sender::Object(object.kind) && step.event.action == Action::Create
        }) else { return };
        let partitions = partitions.iter().map(|table| literal(table)).collect::<Vec<_>>().join(", ");
        // Even an index created with ON ONLY is propagated to partitions
        // created later. The dependency retry must finish the table tree first.
        let create = literal(&step.sql);
        let body = format!("BEGIN
            IF EXISTS (SELECT FROM unnest(ARRAY[{partitions}]::text[]) AS p(name)
                       WHERE pg_catalog.to_regclass(p.name) IS NULL)
            THEN RAISE undefined_table USING MESSAGE = 'Declared partition is not available'; END IF;
            EXECUTE {create};
        END");
        step.sql = format!("DO {}", literal(&body));
    }

    fn view_metadata(&mut self, schema: &str, new: &Object, old: Option<&Object>, alter_options: bool) {
        let Some(metadata) = &new.view_metadata else { return };
        let previous = old.and_then(|object| object.view_metadata.as_ref());
        let name = qualified(schema, &new.name);
        let subject = Subject::object(schema, new);
        if alter_options {
            for sql in metadata.alterations(previous, &name) {
                self.push(59, subject, Action::Alter, sql);
            }
        }
        for sql in metadata.comments(previous, &name) {
            self.push(83, subject, Action::Alter, sql);
        }
    }

    fn object_options(&mut self, schema: &str, new: &Object, old: Option<&Object>) {
        self.view_metadata(schema, new, old, old.is_some());
        self.routine_access(schema, new, old);
        if matches!(new.kind, Kind::Policy | Kind::Trigger)
            && let Some(table) = new.parent.as_deref()
            && let Some(comment) = new.comment.as_deref()
            && old.and_then(|object| object.comment.as_deref()) != Some(comment)
        {
            self.push(
                83,
                Subject::object(schema, new),
                Action::Alter,
                if new.kind == Kind::Policy {
                    super::policy::comment(&qualified(schema, table), &new.name, comment)
                } else {
                    format!(
                        "COMMENT ON TRIGGER {} ON {} IS {}",
                        ident(&new.name),
                        qualified(schema, table),
                        literal(comment),
                    )
                },
            );
        }
        if let Some(placement) = &new.tablespace
            && old.is_some_and(|previous| previous.tablespace.as_ref() != Some(placement))
        {
            let kind = if new.kind == Kind::MaterializedView { "MATERIALIZED VIEW" } else { "INDEX" };
            self.push(
                84,
                Subject::object(schema, new),
                Action::Alter,
                placement.alter(&format!("ALTER {kind} {}", qualified(schema, &new.name))),
            );
        }
        if new.kind == Kind::MaterializedView
            && let Some(previous) = old
            && let Some(options) = &new.storage_options
        {
            self.alter_storage_options(
                Subject::object(schema, new),
                &format!("ALTER MATERIALIZED VIEW {}", qualified(schema, &new.name)),
                previous.storage_options.as_ref(),
                options,
            );
        }
        if let Some(settings) = &new.text_search {
            let name = qualified(schema, &new.name);
            let previous = old.and_then(|object| object.text_search.as_ref());
            match settings.alter(&name, previous, old.is_none()) {
                Ok(steps) => {
                    for (order, statement) in steps {
                        self.push(order, Subject::object(schema, new), Action::Alter, statement);
                    }
                }
                Err(error) => self.blockers.push(error.to_string()),
            }
        }
        if let Some(access) = &new.type_access {
            let previous = old.and_then(|object| object.type_access.as_ref());
            match access.statements(schema, &new.name, new.kind, previous) {
                Ok(steps) => {
                    for (order, statement) in steps {
                        self.push(
                            order,
                            Subject::object(schema, new),
                            Action::Alter,
                            statement,
                        );
                    }
                }
                Err(error) => self.blockers.push(error.to_string()),
            }
        }
        if let Some(kind) = new.kind_sql() {
            let mut name = qualified(schema, &new.name);
            if new.kind == Kind::Aggregate
                && let Some(signature) = &new.identity_arguments
            {
                name.push_str(&format!("({signature})"));
            }
            let subject = Subject::object(schema, new);
            if new.statistics_target != old.and_then(|object| object.statistics_target) {
                let target = new
                    .statistics_target
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "DEFAULT".into());
                self.push(
                    74,
                    subject,
                    Action::Alter,
                    format!("ALTER STATISTICS {name} SET STATISTICS {target}"),
                );
            }
            if let Some(comment) = self.comment_value(
                old.and_then(|object| object.comment.as_ref()),
                new.comment.as_ref(),
            ) {
                self.push(
                    83,
                    subject,
                    Action::Alter,
                    format!("COMMENT ON {kind} {name} IS {comment}"),
                );
            }
            if let Some(owner) = &new.owner
                && old.and_then(|object| object.owner.as_ref()) != Some(owner)
            {
                self.push(
                    87,
                    subject,
                    Action::Alter,
                    format!("ALTER {kind} {name} OWNER TO {}", ident(owner)),
                );
            }
            if let Some(access) = &new.aggregate_access
                && old.and_then(|object| object.aggregate_access.as_ref()) != Some(access)
            {
                if let Some(statement) = new
                    .owner
                    .as_deref()
                    .and_then(|owner| access.statement(schema, &new.name, owner))
                {
                    self.push(99, subject, Action::Alter, statement);
                } else {
                    self.blockers
                        .push(format!("Invalid aggregate grants for {name}"));
                }
            }
        }
        if new.kind == Kind::MaterializedView
            && old.is_some_and(|view| view.materialized_unpopulated != new.materialized_unpopulated)
        {
            let mode = if new.materialized_unpopulated {
                "NO DATA"
            } else {
                "DATA"
            };
            self.push(
                86,
                Subject::object(schema, new),
                Action::Alter,
                format!(
                    "REFRESH MATERIALIZED VIEW {} WITH {mode}",
                    qualified(schema, &new.name)
                ),
            );
        }
        if new.kind == Kind::MaterializedView
            && let Some(method) = new.access_method.as_deref()
            && old.is_some_and(|view| view.access_method.as_deref() != Some(method))
        {
            self.push(
                59,
                Subject::object(schema, new),
                Action::Alter,
                format!(
                    "ALTER MATERIALIZED VIEW {} SET ACCESS METHOD {}",
                    qualified(schema, &new.name),
                    ident(method)
                ),
            );
        }
        if new.sequence_owner.as_ref() != old.and_then(|object| object.sequence_owner.as_ref()) {
            let owner = new
                .sequence_owner
                .as_ref()
                .map(|(table, column)| format!("{}.{}", qualified(schema, table), ident(column)))
                .unwrap_or_else(|| "NONE".into());
            self.push(
                45,
                Subject::object(schema, new),
                Action::Alter,
                format!(
                    "ALTER SEQUENCE {} OWNED BY {owner}",
                    qualified(schema, &new.name)
                ),
            );
        }
        if new.trigger_mode.as_deref()
            != old
                .and_then(|object| object.trigger_mode.as_deref())
                .or(Some("O"))
            && let Some(table) = new.parent.as_deref()
            && let Some(mode) = new.trigger_mode.as_deref()
        {
            let action = match mode {
                "O" => "ENABLE",
                "D" => "DISABLE",
                "A" => "ENABLE ALWAYS",
                "R" => "ENABLE REPLICA",
                _ => {
                    self.blockers
                        .push(format!("Invalid trigger mode: {}", new.name));
                    return;
                }
            };
            // An existing trigger's mode belongs to this physical relation.
            // Its partition clones may have independent modes, outside this DDL.
            let only = if old.is_some() { "ONLY " } else { "" };
            self.push(
                85,
                Subject::object(schema, new),
                if mode == "D" {
                    Action::Disable
                } else {
                    Action::Enable
                },
                format!(
                    "ALTER TABLE {only}{} {action} TRIGGER {}",
                    qualified(schema, table),
                    ident(&new.name)
                ),
            );
        }
    }

    fn routine_access(&mut self, schema: &str, object: &Object, old: Option<&Object>) {
        let (Some(access), Some(keyword), Some(arguments)) = (
            object.routine_access.as_ref(),
            super::routine::keyword(object.kind),
            object.identity_arguments.as_deref(),
        ) else {
            return;
        };
        let previous = old.and_then(|object| object.routine_access.as_ref());
        if previous == Some(access) {
            return;
        }
        let name = qualified(schema, &object.name);
        let target = format!(
            "{keyword} {}",
            super::routine::signature(object.kind, &name, arguments)
        );
        let subject = Subject::object(schema, object);
        let owner_changed = previous.map(|access| &access.owner) != Some(&access.owner);
        if owner_changed {
            self.push(
                100,
                subject,
                Action::Alter,
                format!("ALTER {target} OWNER TO {}", ident(&access.owner)),
            );
        }
        if previous.and_then(|access| access.comment.as_ref()) != access.comment.as_ref() {
            let comment = access
                .comment
                .as_deref()
                .map(literal)
                .unwrap_or_else(|| "NULL".into());
            self.push(
                100,
                subject,
                Action::Alter,
                format!("COMMENT ON {target} IS {comment}"),
            );
        }
        if owner_changed || previous.map(|access| &access.grants) != Some(&access.grants) {
            let identity = format!("{name}({arguments})");
            if let Some(statement) = super::routine::replace_grants(access, &target, &identity) {
                self.push(102, subject, Action::Alter, statement);
            } else {
                self.blockers
                    .push(format!("Invalid EXECUTE grants for {target}"));
            }
        }
    }

    fn drop_object(&mut self, schema: &str, object: &Object, policy: &Policy) {
        let name = qualified(schema, &object.name);
        let relation = object.parent.as_ref().map(|table| qualified(schema, table));
        let (order, sql) = match object.kind {
            Kind::Policy | Kind::Rule => {
                let Some(relation) = relation else {
                    self.blockers
                        .push(format!("Missing policy or rule table: {name}"));
                    return;
                };
                let keyword = if object.kind == Kind::Policy {
                    "POLICY"
                } else {
                    "RULE"
                };
                (
                    10,
                    format!("DROP {keyword} {} ON {relation}", ident(&object.name)),
                )
            }
            Kind::Extension => (
                22,
                format!("DROP EXTENSION {} RESTRICT", ident(&object.name)),
            ),
            Kind::Domain => (22, format!("DROP DOMAIN {name} RESTRICT")),
            Kind::Collation => (22, format!("DROP COLLATION {name} RESTRICT")),
            Kind::Conversion => (15, format!("DROP CONVERSION {name} RESTRICT")),
            Kind::ExtendedStatistics => (15, format!("DROP STATISTICS {name} RESTRICT")),
            Kind::BaseType => {
                let Some(definition) = &object.base_type else {
                    self.blockers.push(format!("Missing base type definition: {name}"));
                    return;
                };
                (22, definition.drop(&name, &policy.type_removals))
            }
            Kind::RangeType => (
                22,
                object.range_dependencies.as_ref().map_or_else(
                    || format!("DROP TYPE {name} RESTRICT"),
                    |dependencies| dependencies.drop(&name, &policy.type_removals),
                ),
            ),
            Kind::ShellType | Kind::CompositeType => {
                (22, format!("DROP TYPE {name} RESTRICT"))
            }
            Kind::Sequence => (20, format!("DROP SEQUENCE IF EXISTS {name}")),
            Kind::View => (12, format!("DROP VIEW {name}")),
            Kind::MaterializedView => (12, format!("DROP MATERIALIZED VIEW {name}")),
            Kind::Aggregate => {
                let Some(args) = object.identity_arguments.as_deref() else {
                    self.blockers
                        .push(format!("Missing aggregate signature: {name}"));
                    return;
                };
                (13, format!("DROP AGGREGATE {name}({args}) RESTRICT"))
            }
            Kind::Function | Kind::Procedure => {
                let keyword = if object.kind == Kind::Function {
                    "FUNCTION"
                } else {
                    "PROCEDURE"
                };
                let Some(args) = object.identity_arguments.as_deref() else {
                    self.blockers
                        .push(format!("Missing routine signature: {name}"));
                    return;
                };
                let signature = super::routine::signature(object.kind, &name, args);
                let if_exists = if super::base_type::routine_key(schema, object)
                    .is_some_and(|key| policy.type_removals.contains(&key))
                {
                    "IF EXISTS "
                } else {
                    ""
                };
                (17, format!("DROP {keyword} {if_exists}{signature}"))
            }
            Kind::Index => (10, format!("DROP INDEX {name}")),
            Kind::TextSearchConfiguration | Kind::TextSearchDictionary |
            Kind::TextSearchParser | Kind::TextSearchTemplate => {
                let order = match object.kind {
                    Kind::TextSearchConfiguration => 11,
                    Kind::TextSearchDictionary => 12,
                    _ => 13,
                };
                let Some(keyword) = super::text_search::keyword(object.kind) else {
                    self.blockers.push(format!("Invalid text search object {name}"));
                    return;
                };
                (order, format!("DROP {keyword} {name} RESTRICT"))
            }
            Kind::Trigger => match relation {
                Some(table) => (
                    10,
                    format!("DROP TRIGGER {} ON {table}", ident(&object.name)),
                ),
                None => return self.blockers.push(format!("Missing trigger table: {name}")),
            },
            _ => match relation {
                Some(table) => {
                    let order = if object.kind == Kind::RefConstraint {
                        10
                    } else {
                        15
                    };
                    (
                        order,
                        format!(
                            "ALTER TABLE {table} DROP CONSTRAINT {}",
                            ident(&object.name)
                        ),
                    )
                }
                None => {
                    return self
                        .blockers
                        .push(format!("Missing constraint table: {name}"));
                }
            },
        };
        // In module mode, unmatched local objects have already been excluded.
        // Replacing a declared index or constraint is atomic with its creation.
        let allow = policy.prune
            || policy.module_scope && (object.kind == Kind::Index || object.is_constraint())
            || policy.contractions.is_some_and(|targets| targets.object(object));
        self.remove(allow, order, Subject::object(schema, object), sql);
    }

    pub async fn apply(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        self.apply_with_datasets(connection, &[], None, None, &[], Default::default())
            .await?;
        Ok(())
    }

    async fn apply_with_datasets(
        &self,
        connection: &mut PgConnection,
        datasets: &[Dataset],
        manifest: Option<&Selection<'_>>,
        sequence_scope: Option<(&BTreeSet<(&str, &str)>, &super::Filters)>,
        listeners: &[Listener],
        writes: super::super::Writes,
    ) -> Result<DataReports, DbAdminError> {
        if !self.blockers.is_empty() {
            return Err(DbAdminError::Plan(self.blockers.join("\n")));
        }
        if self.migration_snapshots {
            sqlx::query("SELECT set_config($1, 'on', true)")
                .bind(migrate::SNAPSHOT_SETTING)
                .execute(&mut *connection)
                .await?;
        }
        let before = self.steps.partition_point(|step| step.order < 10);
        let after = self.steps.partition_point(|step| step.order < 89);
        // Complete the earlier dependency retries before a deferred default
        // can bind to an existing overload or run against an older routine body.
        let defaults = if self.steps[..after]
            .iter()
            .any(|step| step.order == DEFAULT_AFTER_OBJECTS_ORDER)
        {
            self.steps.partition_point(|step| step.order < DEFAULT_AFTER_OBJECTS_ORDER)
        } else {
            after
        };
        // A base type's ELEMENT can itself be another custom type or domain.
        // Resolve that chain before tables and casts parse their definitions.
        let types = if self.base_type_elements.is_empty() {
            before
        } else {
            self.steps.partition_point(|step| step.order <= super::base_type::DERIVED_ORDER)
        };
        let contract = self.steps.partition_point(|step| step.order < 91);
        let after_access = self
            .steps
            .partition_point(|step| step.order < super::migrate::AFTER_ACCESS_ORDER);
        // Hooks run in their declared order and are kept on their own side of
        // expansion and contraction when dependencies require retries.
        self.apply_steps(connection, &self.steps[..before], false)
            .await?;
        self.apply_steps(connection, &self.steps[before..types], true)
            .await?;
        self.apply_steps(connection, &self.steps[types..defaults], true)
            .await?;
        self.apply_steps(connection, &self.steps[defaults..after], true)
            .await?;
        self.apply_steps(connection, &self.steps[after..contract], false)
            .await?;
        let mut sequence_repair_events = Vec::new();
        let repaired_sequences = match sequence_scope {
            Some((tables, filters)) => Some(
                super::super::maintenance::repair_declared_sequences(
                    connection,
                    tables,
                    filters,
                    |binding| {
                        if listeners.is_empty() {
                            return Ok(());
                        }
                        let subject = Subject {
                            schema: &binding.schema,
                            object: &binding.name,
                            parent: Some(&binding.table_name),
                            sender: Sender::Object(Kind::Sequence),
                        };
                        let mut event = Event::new(subject, Action::Alter);
                        let mut blockers = Vec::new();
                        event.notify(listeners, &mut blockers);
                        if !blockers.is_empty() {
                            return Err(DbAdminError::Plan(blockers.join("\n")));
                        }
                        if !event.listeners.is_empty() {
                            sequence_repair_events.push(event);
                        }
                        Ok(())
                    },
                )
                .await?,
            ),
            None => None,
        };
        for dataset in datasets {
            dataset.merge(connection, true, writes).await?;
        }
        let reports = match manifest {
            Some(manifest) => manifest.merge(connection, true, writes).await?,
            None => Vec::new(),
        };
        self.apply_steps(connection, &self.steps[contract..after_access], true)
            .await?;
        let after_dataset = self
            .steps
            .partition_point(|step| step.order < migrate::AFTER_DATASET_ORDER);
        let cleanup = self
            .steps
            .partition_point(|step| step.order < migrate::CLEANUP_ORDER);
        self.apply_steps(connection, &self.steps[after_access..after_dataset], false)
            .await?;
        let after_dataset_decisions = self
            .apply_after_dataset(connection, &self.steps[after_dataset..cleanup], listeners)
            .await?;
        self.apply_steps(connection, &self.steps[cleanup..], false)
            .await?;
        Ok(DataReports {
            datasets: reports,
            repaired_sequences,
            sequence_repair_events,
            after_dataset_decisions,
        })
    }

    async fn apply_after_dataset(
        &self,
        connection: &mut PgConnection,
        steps: &[Step],
        listeners: &[Listener],
    ) -> Result<BTreeMap<String, AfterDatasetDecision>, DbAdminError> {
        let mut decisions = BTreeMap::new();
        // The stable phase sort keeps each migration's hooks together.
        for hooks in steps.chunk_by(|left, right| left.event.object == right.event.object) {
            let event = &hooks[0].event;
            let Some(query) = self.after_dataset_when.get(&event.object) else {
                self.apply_steps(connection, hooks, false).await?;
                continue;
            };
            let applied =
                migrate::after_dataset_applies(connection, &event.schema, &event.object, query)
                    .await?;
            let mut decision = AfterDatasetDecision {
                applied,
                event: None,
            };
            if applied {
                let subject = Subject::structural(Structural::Migration, &event.schema, &event.object);
                let mut event = Event::new(subject, Action::Execute);
                let mut blockers = Vec::new();
                event.notify(listeners, &mut blockers);
                if !blockers.is_empty() {
                    return Err(DbAdminError::Plan(blockers.join("\n")));
                }
                self.apply_steps(connection, hooks, false).await?;
                decision.event = (!event.listeners.is_empty()).then_some(event);
            }
            decisions.insert(event.object.clone(), decision);
        }
        Ok(decisions)
    }

    async fn apply_steps(
        &self,
        connection: &mut PgConnection,
        steps: &[Step],
        retry_dependencies: bool,
    ) -> Result<(), DbAdminError> {
        let mut generation_scopes = BTreeMap::<_, BTreeSet<_>>::new();
        for step in steps.iter().filter(|step| step.drops_generation()) {
            if let Some(table) = &step.event.parent {
                generation_scopes
                    .entry(step.event.object.as_str())
                    .or_default()
                    .insert((step.event.schema.clone(), table.clone()));
            }
        }
        // Repeat only dependency failures. Each attempt has a savepoint so a
        // broken definition cannot leave the surrounding transaction aborted.
        let mut pending = steps.iter().collect::<Vec<_>>();
        while !pending.is_empty() {
            let mut deferred = Vec::new();
            for step in pending.iter().copied() {
                let mut transaction = connection.begin().await?;
                search_path(&mut transaction, &step.event.schema).await?;
                if step.drops_generation() && let Some(table) = &step.event.parent {
                    inheritance::protect_generation_drop(
                        &mut transaction,
                        &step.event.schema,
                        table,
                        &step.event.object,
                        &generation_scopes[step.event.object.as_str()],
                    )
                    .await?;
                } else if let Some(table) = step.recursive_alter_table() {
                    if step.validates_constraint() {
                        inheritance::protect_constraint_validation(
                            &mut transaction, &step.event.schema, table, &self.table_scope,
                        ).await?;
                    } else {
                        inheritance::protect(
                            &mut transaction, &step.event.schema, table, &self.table_scope,
                        ).await?;
                    }
                }
                let trigger = if let Some(options) = &step.trigger_replacement {
                    use super::super::driver::postgresql::triggers;
                    let table = step.event.parent.as_deref().ok_or(DbAdminError::Message(
                        "A trigger replacement requires a parent relation",
                    ))?;
                    Some(triggers::Replacement::prepare(
                        &mut transaction,
                        &step.event.schema,
                        table,
                        &step.event.object,
                        options,
                        &self.table_scope,
                        |schema, table, name| self.trigger_scope.matches_trigger(schema, table, name),
                    ).await?)
                } else {
                    None
                };
                match sqlx::query(sqlx::AssertSqlSafe(step.sql.as_str())).execute(&mut *transaction).await {
                    Ok(_) => {
                        if let Some(trigger) = trigger {
                            trigger.finish(&mut transaction).await?;
                        }
                        transaction.commit().await?;
                    }
                    Err(error) => {
                        let sqlstate = error.as_database_error().and_then(|cause| cause.code());
                        let waits_for_element = sqlstate.as_deref() == Some("42704")
                            && step.event.sender == Sender::Object(Kind::BaseType)
                            && self.base_type_elements.contains(&(step.event.schema.clone(), step.event.object.clone()));
                        let dependency = sqlstate.is_some_and(|code| {
                                super::missing_object(&code)
                                    || code.as_ref() == "2BP01"
                                    || code.as_ref() == "42P16" && step.changes_persistence()
                                    || code.as_ref() == "55000"
                                        && step.sql.starts_with("REFRESH MATERIALIZED VIEW ")
                            });
                        let message = format!(
                            "DDL for {}.{} failed: {}",
                            step.event.schema,
                            step.event.object,
                            DbAdminError::from(error)
                        );
                        if let Err(rollback) = transaction.rollback().await {
                            return Err(DbAdminError::Plan(format!(
                                "{message}\nCould not roll back the DDL savepoint: {}",
                                DbAdminError::from(rollback)
                            )));
                        }
                        // A deferred cast or operator could change how a later
                        // expression resolves even if its deparsed SQL matches.
                        let installs_expression_dependency = matches!(
                            (step.order, step.event.sender),
                            (super::cast::INSTALL_ORDER, Sender::Structural(Structural::Cast))
                                | (super::language::INSTALL_ORDER, Sender::Structural(Structural::Language))
                                | (super::transform::INSTALL_ORDER, Sender::Structural(Structural::Transform))
                                | (super::operator::INSTALL_ORDER, Sender::Structural(Structural::Operator))
                                | (super::operator_class::CLASS_ORDER, Sender::Structural(Structural::OperatorClass))
                                | (super::base_type::INSTALL_ORDER, Sender::Object(Kind::BaseType))
                        );
                        let replaces_access_method = step.order == super::access_method::INSTALL_ORDER
                            && step.event.sender == Sender::Structural(Structural::AccessMethod)
                            && step.event.action == Action::Alter;
                        if dependency
                            && retry_dependencies
                            && (!installs_expression_dependency || waits_for_element)
                            && !replaces_access_method
                        {
                            deferred.push((step, message));
                        } else {
                            return Err(DbAdminError::Plan(message));
                        }
                    }
                }
            }
            if deferred.len() == pending.len() {
                return Err(DbAdminError::Plan(deferred.remove(0).1));
            }
            pending = deferred.into_iter().map(|(step, _)| step).collect();
        }
        Ok(())
    }
}

fn replica_index<'a>(schema: &'a Schema, table: &str, name: &str) -> Option<&'a Object> {
    schema.objects.values().find(|object| {
        matches!(
            object.kind,
            Kind::Index | Kind::PrimaryConstraint | Kind::UniqueConstraint
        ) && object.name == name
            && object.parent.as_deref() == Some(table)
    })
}

pub(super) fn compare(before: &Ddl, after: &Ddl, prune: bool) -> Plan {
    compare_with_enums(before, after, prune, &enums::Changes::default())
}

fn compare_with_enums(
    before: &Ddl,
    after: &Ddl,
    prune: bool,
    enum_changes: &enums::Changes,
) -> Plan {
    let mut plan = Plan {
        preserve_unspecified_comments: after.preserve_unspecified_comments,
        trigger_scope: after.reconciliation_filters(),
        ..Plan::default()
    };
    if let Err(error) = super::operator_class::validate(after) {
        plan.blockers.push(error.to_string());
        return plan;
    }
    plan.add_enum_replacement(enum_changes.replacement.as_ref());
    for (schema, contents) in before.schemas.iter().chain(&after.schemas) {
        plan.table_scope.extend(
            contents
                .tables
                .keys()
                .map(|name| (schema.clone(), name.clone())),
        );
    }
    let transform_prerequisites = super::transform::plan(before, after, prune, &mut plan);
    let policy = Policy {
        prune,
        module_scope: false,
        contractions: None,
        language_handlers: super::language::plan(before, after, prune, &mut plan),
        access_method_handlers: super::access_method::plan(before, after, prune, &mut plan),
        transform_prerequisites,
        base_type_routines: super::base_type::routines(
            after.schemas.values().flat_map(|schema| schema.objects.values()),
        ),
        type_removals: super::base_type::cascade_routines(before, after),
        range_callbacks: after.schemas.iter()
            .flat_map(|(name, desired)| super::base_type::range_callbacks(before.schemas.get(name), desired))
            .collect(),
        range_constructors: super::base_type::range_constructors(
            before.schemas.values().chain(after.schemas.values()),
        ),
    };
    let empty = Schema::default();
    for (name, desired) in &after.schemas {
        if !valid_schema(name) {
            plan.blockers
                .push(format!("System or invalid schema: {name}"));
            continue;
        }
        if let Some(current) = before.schemas.get(name) {
            plan.compare_schema(name, current, desired, &policy, enum_changes);
            super::operator_class::plan(&mut plan, name, current, desired, prune);
            plan.schema_access(name, current, desired);
        } else {
            plan.push(
                25,
                Subject::structural(Structural::Schema, name, name),
                Action::Create,
                format!("CREATE SCHEMA {}", ident(name)),
            );
            plan.compare_schema(name, &empty, desired, &policy, enum_changes);
            super::operator_class::plan(&mut plan, name, &empty, desired, prune);
            plan.schema_access(name, &empty, desired);
        }
        super::default_access::plan(
            &mut plan,
            Some(name),
            before
                .schemas
                .get(name)
                .and_then(|current| current.default_privileges.as_deref()),
            desired.default_privileges.as_deref(),
        );
    }
    for (name, schema) in &before.schemas {
        if after.remove_schemas.contains(name) {
            plan.compare_schema(name, schema, &empty, &policy, enum_changes);
            super::operator_class::plan(&mut plan, name, schema, &empty, prune);
            plan.remove(
                prune,
                23,
                Subject::structural(Structural::Schema, name, name),
                format!("DROP SCHEMA {}", ident(name)),
            );
        }
    }
    for (schema, name) in super::operator_class::affected_indexes(before, after) {
        let index = |contents: &Schema| {
            contents.objects.iter().find(|(_, object)| object.kind == Kind::Index && object.name == name)
                .map(|(key, _)| key.clone())
        };
        if let Some(key) = index(&before.schemas[schema]) {
            let old = &before.schemas[schema].objects[&key];
            if let Some(new) = after.schemas.get(schema).and_then(|contents| contents.objects.get(&key))
                .filter(|new| old.same_definition(new))
            {
                // Rebuild standalone indexes in scope when PostgreSQL assigns a
                // new OID to their operator class. RESTRICT protects other uses.
                plan.recreate_object(schema, old, new, &policy);
            }
        }
    }
    match foreign::plan(before, after, prune) {
        Ok(actions) => {
            for step in actions {
                plan.push(
                    step.order,
                    Subject::structural(step.kind, "pg_catalog", &step.object),
                    step.action,
                    step.sql,
                );
            }
        }
        Err(error) => plan.blockers.push(error.to_string()),
    }
    let cast_dependencies = super::cast::plan(before, after, prune, &mut plan);
    let operator_dependencies = super::operator::plan(before, after, prune, &mut plan);
    // Install dependent row types and functions before table defaults and
    // generated expressions are parsed using their casts or operators.
    for step in &mut plan.steps {
        let subject = (step.event.schema.as_str(), step.event.object.as_str());
        if step.order == 50
            && step.event.sender == Sender::Object(Kind::Function)
            && (cast_dependencies.functions.contains(&subject)
                || operator_dependencies.functions.contains(&subject))
        {
            step.order = 38;
        } else if step.order == 40
            && step.event.sender == Sender::Structural(Structural::Table)
            && (cast_dependencies.row_types.contains(&subject)
                || operator_dependencies.row_types.contains(&subject))
        {
            step.order = 37;
        }
    }
    super::publication::plan(before, after, prune, &mut plan);
    super::subscription::plan(before, after, prune, &mut plan);
    super::event_trigger::plan(before, after, prune, &mut plan);
    let created_triggers = plan
        .steps
        .iter()
        .filter(|step| {
            step.event.sender == Sender::Object(Kind::Trigger) && step.event.action == Action::Create
        })
        .filter_map(|step| {
            Some(super::super::driver::postgresql::triggers::TriggerIdentity {
                schema: step.event.schema.clone(),
                table: step.event.parent.clone()?,
                name: step.event.object.clone(),
            })
        })
        .collect();
    super::trigger_clones::plan(before, after, &created_triggers, &mut plan);
    super::partition_index::plan(before, after, &mut plan);
    plan.protect_incomplete_partition_index_drops(before);
    plan.partition_index_tablespaces(before, after);
    super::default_access::plan(
        &mut plan,
        None,
        before.default_privileges.as_deref(),
        after.default_privileges.as_deref(),
    );
    plan.trigger_transition_events(after.schemas.iter().map(|(name, schema)| (name.as_str(), schema)));
    plan.sort();
    plan
}

pub async fn reconcile_json(
    connection: &mut PgConnection,
    target: &Ddl,
    apply: bool,
    prune: bool,
    manifest: Option<Selection<'_>>,
    writes: super::super::Writes,
) -> Result<Plan, DbAdminError> {
    let mode = if apply {
        Reconciliation::Apply
    } else {
        Reconciliation::Preview
    };
    Box::pin(reconcile(connection, target, prune, mode, manifest.as_ref(), writes)).await
}

pub async fn reconcile_migration(
    connection: &mut PgConnection,
    target: &Ddl,
    prune: bool,
    name: &str,
    rehearse: bool,
    manifest: Option<Selection<'_>>,
    writes: super::super::Writes,
) -> Result<Plan, DbAdminError> {
    reconcile(
        connection,
        target,
        prune,
        Reconciliation::Migration { name, rehearse },
        manifest.as_ref(),
        writes,
    )
    .await
}

#[derive(Clone, Copy)]
enum Reconciliation<'a> {
    Apply,
    Preview,
    Migration { name: &'a str, rehearse: bool },
}

impl<'a> Reconciliation<'a> {
    fn migration_name(self) -> Option<&'a str> {
        match self {
            Self::Migration { name, .. } => Some(name),
            _ => None,
        }
    }

    fn executes(self) -> bool {
        matches!(self, Self::Apply | Self::Migration { rehearse: true, .. })
    }

    fn rehearses(self) -> bool {
        matches!(self, Self::Migration { rehearse: true, .. })
    }
}

async fn reconcile(
    connection: &mut PgConnection,
    target: &Ddl,
    prune: bool,
    mode: Reconciliation<'_>,
    manifest: Option<&Selection<'_>>,
    writes: super::super::Writes,
) -> Result<Plan, DbAdminError> {
    let mut names = BTreeSet::new();
    for migration in &target.migrations {
        if !names.insert(migration.name.as_str()) {
            return Err(DbAdminError::Message("A DDL migration name is duplicated"));
        }
    }
    let selected = mode.migration_name();
    if let Some(name) = selected
        && !names.contains(name)
    {
        return Err(DbAdminError::Plan(format!("Unknown DDL migration {name}")));
    }
    let mut transaction = connection.begin().await?;
    let result = reconcile_transaction(&mut transaction, target, prune, mode, manifest, writes).await;
    if matches!(mode, Reconciliation::Apply)
        && result.as_ref().is_ok_and(|plan| plan.blockers.is_empty())
    {
        transaction.commit().await?;
    } else if let Err(rollback) = transaction.rollback().await {
        return match result {
            Err(error) => Err(DbAdminError::Plan(format!(
                "{error}\nCould not roll back the DDL transaction: {}",
                DbAdminError::from(rollback),
            ))),
            Ok(plan) if !plan.blockers.is_empty() => Err(DbAdminError::Plan(format!(
                "{}\nCould not roll back the DDL transaction: {}",
                plan.blockers.join("\n"),
                DbAdminError::from(rollback),
            ))),
            Ok(_) => Err(rollback.into()),
        };
    }
    result
}

async fn reconcile_transaction(
    connection: &mut PgConnection,
    target: &Ddl,
    prune: bool,
    mode: Reconciliation<'_>,
    manifest: Option<&Selection<'_>>,
    writes: super::super::Writes,
) -> Result<Plan, DbAdminError> {
    super::use_standard_array_literals(connection).await?;
    if mode.executes() || !target.renames.is_empty() {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK_KEY)
            .execute(&mut *connection)
            .await?;
    }
    let selected = mode.migration_name();
    let schemas: Vec<_> = target
        .schemas
        .keys()
        .chain(&target.remove_schemas)
        .cloned()
        .collect();
    validate_scope(target)?;
    for (schema, contents) in &target.schemas {
        if !valid_schema(schema) {
            return Err(DbAdminError::Plan(format!(
                "System or invalid schema: {schema}"
            )));
        }
        for (table, definition) in &contents.tables {
            let columns: BTreeSet<_> = definition
                .columns
                .iter()
                .map(|column| &column.name)
                .collect();
            if columns.len() != definition.columns.len() {
                return Err(DbAdminError::Plan(format!(
                    "Duplicate DDL column in {schema}.{table}"
                )));
            }
        }
    }
    let filters = target.reconciliation_filters();
    let mut desired = target.clone();
    filters.apply(&mut desired);
    if filters.selects_foreign_data() {
        // Existing objects still provide dependencies for selected tables and
        // mappings. Only the desired mutations are restricted.
        filters.apply_foreign_data(&mut desired, true);
    }
    let mut listeners = BTreeSet::new();
    if target
        .listeners
        .iter()
        .any(|rule| rule.name.is_empty() || !listeners.insert(&rule.name))
    {
        return Err(DbAdminError::Message(
            "DDL listeners require distinct nonempty names",
        ));
    }
    let mut originals = schemas.clone();
    originals.extend(
        target
            .renames
            .iter()
            .map(|rename| rename.subject().schema)
            .filter(|schema| valid_schema(schema))
            .map(str::to_owned),
    );
    originals.sort();
    originals.dedup();
    let mut live = inspect(connection, &originals).await?;
    filters.apply(&mut live);

    let mut migrations = Vec::new();
    let mut inspection = None;
    let mut selected_applies = true;
    for migration in &target.migrations {
        if selected.is_some_and(|name| name != migration.name) {
            continue;
        }
        migration.validate_statements()?;
        let applicable = migration.applies(&live, &desired)?;
        if selected.is_some() {
            selected_applies = applicable;
            inspection = Some(migration.inspection(applicable));
        }
        if applicable {
            migration.validate_snapshot_scope(&live)?;
            migrations.push(migration);
        }
    }
    let mut snapshots = BTreeSet::new();
    let mut snapshot_sources = BTreeMap::new();
    for migration in &migrations {
        for snapshot in &migration.snapshots {
            if !snapshots.insert(snapshot.name.as_str()) {
                return Err(DbAdminError::Plan(format!(
                    "Applicable migrations share snapshot name {}",
                    snapshot.name,
                )));
            }
            snapshot_sources
                .entry(snapshot.source(&migration.schema))
                .or_insert(*migration);
        }
    }
    migrate::validate_snapshot_lengths(connection, snapshots.iter().copied()).await?;

    for rename in &target.renames {
        rename.validate(&desired)?;
    }
    let mut datasets = Vec::new();
    for dataset in &target.datasets {
        let (schema, table) = dataset.scope();
        if !desired
            .schemas
            .get(schema)
            .is_some_and(|definition| definition.tables.contains_key(table))
        {
            return Err(DbAdminError::Plan(format!(
                "Dataset table is outside the DDL scope: {schema}.{table}"
            )));
        }
        datasets.push(format!("{schema}.{table}"));
    }
    if let Some(manifest) = manifest {
        let inline: BTreeSet<_> = target.datasets.iter().map(Dataset::scope).collect();
        for (schema, table) in manifest.scopes() {
            if inline.contains(&(schema, table)) {
                return Err(DbAdminError::Plan(format!(
                    "Dataset table is configured in both the DDL and manifest: {schema}.{table}"
                )));
            }
            if !desired
                .schemas
                .get(schema)
                .and_then(|contents| contents.tables.get(table))
                .is_some_and(|table| table.foreign.is_none())
            {
                return Err(DbAdminError::Plan(format!(
                    "Manifest dataset requires a local table in the DDL scope: {schema}.{table}"
                )));
            }
            datasets.push(format!("{schema}.{table}"));
        }
    }
    let mut before_hooks = Plan {
        migration_snapshots: !snapshots.is_empty(),
        ..Plan::default()
    };
    let mut after_hooks = Plan::default();
    let replan = migrations
        .iter()
        .any(|migration| !migration.before.is_empty());
    // Keep source rows stable from the snapshot through the before and
    // after hooks. Acquire locks in the same order across migrations.
    for (source, migration) in snapshot_sources {
        before_hooks.push(
            4,
            Subject::structural(Structural::Migration, &migration.schema, &migration.name),
            Action::Execute,
            format!("LOCK TABLE {source} IN SHARE ROW EXCLUSIVE MODE"),
        );
    }
    for migration in migrations {
        let subject =
            Subject::structural(Structural::Migration, &migration.schema, &migration.name);
        for snapshot in &migration.snapshots {
            before_hooks.push(
                5,
                subject,
                Action::Execute,
                snapshot.create(&migration.schema),
            );
        }
        for sql in &migration.before {
            before_hooks.push(5, subject, Action::Execute, sql.clone());
        }
        for sql in &migration.after {
            after_hooks.push(
                migration.after_order(),
                subject,
                Action::Execute,
                sql.clone(),
            );
        }
        if let Some(condition) = &migration.after_dataset_when {
            after_hooks
                .after_dataset_when
                .insert(migration.name.clone(), condition.clone());
        }
        for sql in &migration.after_dataset {
            after_hooks.push(
                migrate::AFTER_DATASET_ORDER,
                subject,
                Action::Execute,
                sql.clone(),
            );
        }
        for snapshot in &migration.snapshots {
            after_hooks.push(
                migrate::CLEANUP_ORDER,
                subject,
                Action::Execute,
                snapshot.drop(),
            );
        }
    }
    before_hooks.notify(&target.listeners);
    after_hooks.notify(&target.listeners);
    let executes = mode.executes() && selected_applies;
    let hook_vetoed = !before_hooks.blockers.is_empty() || !after_hooks.blockers.is_empty();
    let preserve_enum_scope = executes && replan && !desired.enum_mappings.is_empty();
    // Known events and ENUM replacement scope must be established before hooks.
    // Other executions can plan against the catalogue after the hooks.
    let (mut plan, catalogue_blockers, planned_enums) =
        if !hook_vetoed && (!executes || !replan || !target.listeners.is_empty() || preserve_enum_scope) {
            plan_structure(connection, target, &desired, &filters, &schemas, prune, None).await?
        } else {
            (Plan::default(), 0, enums::Changes::default())
        };
    let structural_vetoed = plan.blockers.len() > catalogue_blockers;
    let applied = executes && !hook_vetoed && !structural_vetoed;
    if applied {
        if !replan && !plan.blockers.is_empty() {
            return Err(DbAdminError::Plan(plan.blockers.join("\n")));
        }
        if mode.rehearses() {
            super::super::driver::postgresql::triggers::protect_simulated_ddl(connection)
                .await?;
        }
        before_hooks.apply(connection).await?;
        if replan {
            // Replacement SQL contains the initial guards for columns, trees,
            // views and foreign keys. Keep those guards while replanning the
            // other operations against the catalogue after the hooks.
            let replacement = planned_enums.replacement.is_some().then_some(planned_enums);
            (plan, _, _) = plan_structure(
                connection,
                target,
                &desired,
                &filters,
                &schemas,
                prune,
                replacement,
            )
            .await?;
        }
    } else if replan {
        // A non-executing preview does not run user SQL. The current schema
        // comparison is provisional until the before phase is actually run.
        plan.provisional_schema = true;
        plan.provisional_blockers = plan.blockers.drain(..catalogue_blockers).collect();
    }

    plan.steps.append(&mut after_hooks.steps);
    plan.after_dataset_when = after_hooks.after_dataset_when;
    plan.blockers.append(&mut after_hooks.blockers);
    plan.sort();
    if applied {
        let sequence_tables = desired.repair_sequences.then(|| {
            desired
                .schemas
                .iter()
                .flat_map(|(schema, contents)| {
                    contents.tables.iter().filter_map(|(name, table)| {
                        table.foreign.is_none().then_some((schema.as_str(), name.as_str()))
                    })
                })
                .collect()
        });
        let reports = plan
            .apply_with_datasets(
                connection,
                &target.datasets,
                manifest,
                sequence_tables.as_ref().map(|tables| (tables, &filters)),
                &target.listeners,
                writes,
            )
            .await?;
        plan.dataset_reports = reports.datasets;
        plan.repaired_sequences = reports.repaired_sequences;
        plan.sequence_repair_events = reports.sequence_repair_events;
        plan.after_dataset_decisions = reports.after_dataset_decisions;
        let mut current = inspect(connection, &schemas).await?;
        filters.apply(&mut current);
        inheritance::verified(&current, &desired)?;
        if !compare(&current, &desired, false).is_empty() {
            return Err(DbAdminError::Message(
                "PostgreSQL DDL did not converge; all changes were rolled back",
            ));
        }
    }
    plan.steps.append(&mut before_hooks.steps);
    plan.blockers.append(&mut before_hooks.blockers);
    plan.sort();
    plan.datasets = datasets;
    plan.migration = inspection;
    if let Some(inspection) = &mut plan.migration {
        inspection.rehearsed = applied && mode.rehearses();
    }
    Ok(plan)
}

async fn plan_structure(
    connection: &mut PgConnection,
    target: &Ddl,
    desired: &Ddl,
    filters: &super::Filters,
    schemas: &[String],
    prune: bool,
    planned_enums: Option<enums::Changes>,
) -> Result<(Plan, usize, enums::Changes), DbAdminError> {
    // Let PostgreSQL update dependencies for declarative renames in a savepoint.
    // The executable plan will replay them after the before phase.
    let mut simulated = connection.begin().await?;
    let mut renames = Plan::default();
    for rename in &target.renames {
        if let Some(step) = rename.prepare(&mut simulated).await? {
            renames.push(8, rename.subject(), Action::Rename, step.sql.clone());
            if let Some(planned) = renames.steps.last_mut() {
                planned
                    .event
                    .notify(&target.listeners, &mut renames.blockers);
            }
            if !renames.blockers.is_empty() {
                simulated.rollback().await?;
                return Ok((renames, 0, enums::Changes::default()));
            }
            if renames.steps.len() == 1 {
                super::super::driver::postgresql::triggers::protect_simulated_ddl(
                    &mut simulated,
                )
                .await?;
            }
            search_path(&mut simulated, &step.schema).await?;
            sqlx::query(sqlx::AssertSqlSafe(step.sql.as_str())).execute(&mut *simulated).await?;
        }
    }
    let mut before = inspect(&mut simulated, schemas).await?;
    filters.apply(&mut before);
    let enum_changes = match planned_enums {
        Some(changes) => changes,
        None => enums::prepare(&mut simulated, &before, desired, prune).await?,
    };
    simulated.rollback().await?;
    let mut plan = compare_with_enums(&before, desired, prune, &enum_changes);
    let catalogue_blockers = plan.blockers.len();
    plan.notify(&target.listeners);
    plan.steps.append(&mut renames.steps);
    Ok((plan, catalogue_blockers, enum_changes))
}
