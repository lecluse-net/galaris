use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection};

use super::{Ddl, Kind, Object, Schema, literal, qualified, search_path, valid_schema};
use crate::core::dbadmin::{DbAdminError, driver::postgresql::catalog};

pub(super) const SHELL_ORDER: u8 = 27;
pub(super) const ROUTINE_ORDER: u8 = 28;
pub(super) const INSTALL_ORDER: u8 = 29;
pub(super) const DERIVED_ORDER: u8 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Name {
    schema: String,
    name: String,
}

impl Name {
    fn sql(&self) -> String {
        qualified(&self.schema, &self.name)
    }

    fn valid(&self) -> bool {
        !self.name.is_empty()
            && !self.name.contains('\0')
            && !self.schema.contains('\0')
            && (valid_schema(&self.schema)
                || matches!(self.schema.as_str(), "pg_catalog" | "information_schema"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Routine {
    schema: String,
    name: String,
    arguments: String,
}

impl Routine {
    fn valid(&self) -> bool {
        Name {
            schema: self.schema.clone(),
            name: self.name.clone(),
        }
        .valid()
            && !self.arguments.contains('\0')
    }

    fn sql(&self) -> String {
        qualified(&self.schema, &self.name)
    }

    fn key(&self) -> (&str, &str, &str) {
        (&self.schema, &self.name, &self.arguments)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct RangeDependencies {
    #[serde(skip_serializing_if = "Option::is_none")]
    canonical: Option<Routine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtype_diff: Option<Routine>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    constructors: BTreeSet<Routine>,
}

impl RangeDependencies {
    pub(super) fn needs_shell(&self) -> bool {
        self.canonical.is_some()
    }

    fn callbacks(&self) -> impl Iterator<Item = &Routine> {
        self.canonical.iter().chain(&self.subtype_diff)
    }

    pub(super) fn routines(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.callbacks().chain(&self.constructors).map(Routine::key)
    }

    pub(super) fn valid(&self) -> bool {
        self.callbacks().chain(&self.constructors).all(Routine::valid)
    }

    pub(super) fn drop(&self, name: &str, routines: &BTreeSet<(&str, &str, &str)>) -> String {
        guarded_drop(name, "r", self.canonical.iter(), routines)
    }
}

pub(super) async fn inspect_range_dependencies(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, RangeDependencies>, DbAdminError> {
    let rows = catalog::range_dependencies(connection, schema).await?;
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in rows {
        groups.entry(row.routine_schema.clone()).or_default().push(row);
    }
    let mut dependencies = BTreeMap::<_, RangeDependencies>::new();
    if groups.is_empty() {
        return Ok(dependencies);
    }

    // Routine identities use the routine's own schema search path. This also
    // keeps arrays and shadowed type names consistent with ordinary export.
    let mut scope = connection.begin().await?;
    for (namespace, rows) in groups {
        search_path(&mut scope, &namespace).await?;
        let identities = rows.iter().map(|row| row.routine_oid).collect::<Vec<_>>();
        let arguments = catalog::routine_arguments(&mut scope, &identities)
            .await?
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        for row in rows {
            let arguments = arguments.get(&row.routine_oid).ok_or(DbAdminError::Message(
                "A PostgreSQL range dependency disappeared during inspection",
            ))?;
            let routine = Routine {
                schema: namespace.clone(),
                name: row.routine_name,
                arguments: arguments.clone(),
            };
            let range = dependencies.entry(row.range_name).or_default();
            match row.role.as_str() {
                "canonical" => range.canonical = Some(routine),
                "subtype-diff" => range.subtype_diff = Some(routine),
                "constructor" => {
                    range.constructors.insert(routine);
                }
                _ => return Err(DbAdminError::Message("Unknown PostgreSQL range dependency")),
            }
        }
    }
    scope.rollback().await?;
    Ok(dependencies)
}

pub(super) fn range_callbacks<'a>(
    before: Option<&Schema>,
    after: &'a Schema,
) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    after.objects.iter()
        .filter(|(_, object)| object.range_dependencies.is_some())
        .filter(move |(key, desired)| {
            before
                .and_then(|current| current.objects.get(*key))
                .is_none_or(|current| !current.same_definition(desired))
        })
        .filter_map(|(_, object)| object.range_dependencies.as_ref())
        .flat_map(RangeDependencies::callbacks)
        .map(Routine::key)
}

pub(super) fn range_constructors<'a>(
    schemas: impl Iterator<Item = &'a Schema>,
) -> BTreeSet<(&'a str, &'a str, &'a str)> {
    schemas.flat_map(|schema| schema.objects.values())
        .filter_map(|object| object.range_dependencies.as_ref())
        .flat_map(|dependencies| &dependencies.constructors)
        .map(Routine::key)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Role {
    Input,
    Output,
    Receive,
    Send,
    TypmodIn,
    TypmodOut,
    Analyze,
    Subscript,
}

impl Role {
    fn sql(self) -> &'static str {
        match self {
            Self::Input => "INPUT",
            Self::Output => "OUTPUT",
            Self::Receive => "RECEIVE",
            Self::Send => "SEND",
            Self::TypmodIn => "TYPMOD_IN",
            Self::TypmodOut => "TYPMOD_OUT",
            Self::Analyze => "ANALYZE",
            Self::Subscript => "SUBSCRIPT",
        }
    }

    fn mutable(self) -> bool {
        !matches!(self, Self::Input | Self::Output)
    }

    fn cyclic(self) -> bool {
        matches!(
            self,
            Self::Input | Self::Output | Self::Receive | Self::Send
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Alignment {
    Char,
    Int2,
    Int4,
    Double,
}

impl Alignment {
    fn sql(self) -> &'static str {
        match self {
            Self::Char => "char",
            Self::Int2 => "int2",
            Self::Int4 => "int4",
            Self::Double => "double",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Storage {
    Plain,
    External,
    Extended,
    Main,
}

impl Storage {
    fn sql(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::External => "external",
            Self::Extended => "extended",
            Self::Main => "main",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    functions: BTreeMap<Role, Routine>,
    internal_length: i16,
    passed_by_value: bool,
    alignment: Alignment,
    storage: Storage,
    category: String,
    preferred: bool,
    default: Option<String>,
    element: Option<Name>,
    delimiter: String,
    collatable: bool,
}

impl Definition {
    pub(super) fn has_element(&self) -> bool {
        self.element.is_some()
    }

    pub(super) fn valid(&self) -> bool {
        self.functions.contains_key(&Role::Input)
            && self.functions.contains_key(&Role::Output)
            && self.functions.values().all(Routine::valid)
            && (self.internal_length > 0 || self.internal_length == -1)
            && self.category.len() == 1
            && !self.category.contains('\0')
            && self.delimiter.len() == 1
            && !self.delimiter.contains('\0')
            && self.element.as_ref().is_none_or(Name::valid)
    }

    pub(super) fn create(&self, name: &str) -> String {
        let length = if self.internal_length == -1 {
            "VARIABLE".into()
        } else {
            self.internal_length.to_string()
        };
        let mut options = vec![
            format!("INTERNALLENGTH = {length}"),
            format!("ALIGNMENT = {}", self.alignment.sql()),
            format!("STORAGE = {}", self.storage.sql()),
            format!("CATEGORY = {}", literal(&self.category)),
            format!("PREFERRED = {}", self.preferred),
            format!("DELIMITER = {}", literal(&self.delimiter)),
            format!("COLLATABLE = {}", self.collatable),
        ];
        options.extend(
            self.functions
                .iter()
                .map(|(role, routine)| format!("{} = {}", role.sql(), routine.sql())),
        );
        if self.passed_by_value {
            options.push("PASSEDBYVALUE".into());
        }
        if let Some(default) = &self.default {
            options.push(format!("DEFAULT = {}", literal(default)));
        }
        if let Some(element) = &self.element {
            options.push(format!("ELEMENT = {}", element.sql()));
        }
        format!("CREATE TYPE {name} ({})", options.join(", "))
    }

    pub(super) fn alter(&self, old: &Self, name: &str) -> Option<String> {
        let mut baseline = old.clone();
        baseline.storage = self.storage;
        baseline.functions.retain(|role, _| !role.mutable());
        baseline.functions.extend(
            self.functions
                .iter()
                .filter(|(role, _)| role.mutable())
                .map(|(role, routine)| (*role, routine.clone())),
        );
        if *self != baseline {
            return None;
        }
        let roles = self
            .functions
            .keys()
            .chain(old.functions.keys())
            .filter(|role| role.mutable())
            .collect::<BTreeSet<_>>();
        let mut updates = Vec::new();
        for role in roles {
            let current = self.functions.get(role);
            if old.functions.get(role) != current {
                let routine = current.map_or_else(|| "NONE".into(), Routine::sql);
                updates.push(format!("{} = {routine}", role.sql()));
            }
        }
        if old.storage != self.storage {
            updates.push(format!("STORAGE = {}", self.storage.sql()));
        }
        Some(format!("ALTER TYPE {name} SET ({})", updates.join(", ")))
    }

    fn cyclic_routines(&self) -> impl Iterator<Item = &Routine> {
        self.functions
            .iter()
            .filter(|(role, _)| role.cyclic())
            .map(|(_, routine)| routine)
    }

    pub(super) fn drop(&self, name: &str, routines: &BTreeSet<(&str, &str, &str)>) -> String {
        guarded_drop(name, "b", self.cyclic_routines(), routines)
    }
}

fn guarded_drop<'a>(
    name: &str,
    type_kind: &str,
    callbacks: impl Iterator<Item = &'a Routine>,
    routines: &BTreeSet<(&str, &str, &str)>,
) -> String {
    let callback_oids = callbacks
        .filter(|routine| routines.contains(&routine.key()))
        .map(|routine| {
            let signature = format!("{}({})", routine.sql(), routine.arguments);
            format!("pg_catalog.to_regprocedure({})::oid", literal(&signature))
        })
        .collect::<Vec<_>>()
        .join(", ");
    if callback_oids.is_empty() {
        return format!("DROP TYPE {name} RESTRICT");
    }
    // RESTRICT cannot break a type's signature cycle. Lock dependency writes
    // and read the complete catalog after obtaining the lock before CASCADE.
    let blockers = catalog::type_removal_blockers(name, type_kind, &callback_oids);
    let body = format!("BEGIN
        IF pg_catalog.current_setting('transaction_isolation') NOT IN ('read committed', 'read uncommitted')
        THEN RAISE active_sql_transaction USING MESSAGE = 'Cyclic PostgreSQL type removal requires a current catalog snapshot';
        END IF;
        LOCK TABLE pg_catalog.pg_event_trigger, pg_catalog.pg_depend IN SHARE ROW EXCLUSIVE MODE;
        IF pg_catalog.current_setting('event_triggers', true) IS DISTINCT FROM 'off'
           AND EXISTS (
               SELECT FROM pg_catalog.pg_event_trigger
               WHERE evtevent = 'ddl_command_start'
                 AND (evttags IS NULL OR 'DROP TYPE' = ANY(evttags))
                 AND (evtenabled = 'A'
                      OR (evtenabled = 'R' AND pg_catalog.current_setting('session_replication_role') = 'replica')
                      OR (evtenabled = 'O' AND pg_catalog.current_setting('session_replication_role') <> 'replica'))
           )
        THEN RAISE object_not_in_prerequisite_state
            USING MESSAGE = 'An active DROP TYPE start trigger may change the checked type dependencies';
        END IF;
        IF EXISTS ({blockers})
        THEN RAISE dependent_objects_still_exist USING MESSAGE = 'Objects outside the type removal still depend on it';
        END IF;
        DROP TYPE {name} CASCADE;
    END");
    format!("DO {}", literal(&body))
}

pub(super) fn routines<'a>(
    objects: impl Iterator<Item = &'a Object>,
) -> BTreeSet<(&'a str, &'a str, &'a str)> {
    objects
        .filter_map(|object| object.base_type.as_ref())
        .flat_map(|definition| definition.functions.values().map(Routine::key))
        .collect()
}

pub(super) fn shell(schema: &str, name: &str) -> String {
    let qualified = qualified(schema, name);
    let namespace = literal(schema);
    let type_name = literal(name);
    // to_regtype returns NULL for an incomplete type.
    let body = format!("BEGIN
        IF NOT EXISTS (
            SELECT FROM pg_catalog.pg_type t
            JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
            WHERE n.nspname = {namespace} AND t.typname = {type_name} AND NOT t.typisdefined
        ) THEN CREATE TYPE {qualified}; END IF;
    END");
    format!("DO {}", literal(&body))
}

pub(super) fn routine_key<'a>(
    schema: &'a str,
    object: &'a Object,
) -> Option<(&'a str, &'a str, &'a str)> {
    if object.kind != Kind::Function {
        return None;
    }
    Some((schema, &object.name, object.identity_arguments.as_deref()?))
}

pub(super) fn cascade_routines<'a>(
    before: &'a Ddl,
    after: &Ddl,
) -> BTreeSet<(&'a str, &'a str, &'a str)> {
    let removes = |schema: &str, key: &str| {
        after.remove_schemas.contains(schema)
            || after
                .schemas
                .get(schema)
                .is_some_and(|desired| !desired.objects.contains_key(key))
    };
    let filters = after.reconciliation_filters();
    before
        .schemas
        .iter()
        .flat_map(|(schema, contents)| {
            contents
                .objects
                .iter()
                .filter(|(key, _)| removes(schema, key))
                .flat_map(|(_, object)| {
                    object.base_type.iter().flat_map(Definition::cyclic_routines)
                        .chain(object.range_dependencies.iter().filter_map(|range| range.canonical.as_ref()))
                })
        })
        .filter(|routine| {
            before.schemas.get(&routine.schema).is_some_and(|contents| {
                contents.objects.iter().any(|(key, object)| {
                    routine_key(&routine.schema, object) == Some(routine.key())
                        && removes(&routine.schema, key)
                        && filters.accepts_object(&routine.schema, object, false)
                })
            })
        })
        .map(Routine::key)
        .collect()
}
