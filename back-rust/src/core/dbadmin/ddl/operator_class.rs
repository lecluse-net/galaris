use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Plan, Schema,
    event::{Action, Structural, Subject},
    ident, literal, operator, qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub(super) const CLASS_ORDER: u8 = 65;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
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
            && (valid_schema(&self.schema)
                || matches!(self.schema.as_str(), "pg_catalog" | "information_schema"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Member {
    Operator {
        number: i16,
        left: Name,
        right: Name,
        operator: Name,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order_by: Option<Name>,
    },
    Function {
        number: i16,
        left: Name,
        right: Name,
        function: Name,
        arguments: Vec<Name>,
    },
}

impl Member {
    fn identity(&self) -> (bool, i16, &Name, &Name) {
        match self {
            Self::Operator {
                number,
                left,
                right,
                ..
            } => (false, *number, left, right),
            Self::Function {
                number,
                left,
                right,
                ..
            } => (true, *number, left, right),
        }
    }

    fn valid(&self) -> bool {
        let (_, number, left, right) = self.identity();
        number > 0
            && left.valid()
            && right.valid()
            && match self {
                Self::Operator {
                    operator, order_by, ..
                } => {
                    operator.valid()
                        && operator::valid_name(&operator.name)
                        && order_by.as_ref().is_none_or(Name::valid)
                }
                Self::Function {
                    function,
                    arguments,
                    ..
                } => function.valid() && arguments.iter().all(Name::valid),
            }
    }

    fn add_sql(&self) -> String {
        let (_, number, left, right) = self.identity();
        let types = format!("({}, {})", left.sql(), right.sql());
        match self {
            Self::Operator {
                operator, order_by, ..
            } => {
                let name = operator::qualified_name(&operator.schema, &operator.name);
                let purpose = order_by.as_ref().map_or_else(
                    || "FOR SEARCH".into(),
                    |family| format!("FOR ORDER BY {}", family.sql()),
                );
                format!("OPERATOR {number} {name} {types} {purpose}")
            }
            Self::Function {
                function,
                arguments,
                ..
            } => {
                let name = function.sql();
                let arguments = arguments
                    .iter()
                    .map(Name::sql)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("FUNCTION {number} {types} {name}({arguments})")
            }
        }
    }

    fn drop_sql(&self) -> String {
        let (function, number, left, right) = self.identity();
        let kind = if function { "FUNCTION" } else { "OPERATOR" };
        format!("{kind} {number} ({}, {})", left.sql(), right.sql())
    }

    fn sort_family(&self) -> Option<&Name> {
        match self {
            Self::Operator { order_by, .. } => order_by.as_ref(),
            Self::Function { .. } => None,
        }
    }
}

fn validate_members(members: &[Member]) -> bool {
    let mut keys = BTreeSet::new();
    members
        .iter()
        .all(|member| member.valid() && keys.insert(member.identity()))
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Family {
    pub(super) name: String,
    pub(super) method: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    members: Vec<Member>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
}

impl Family {
    pub(super) fn changes_to(&self, desired: &Self) -> bool {
        self.owner != desired.owner && desired.owner.is_some()
            || self.comment != desired.comment
            || member_map(&self.members) != member_map(&desired.members)
    }

    pub(super) fn sort_families(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.members
            .iter()
            .filter_map(Member::sort_family)
            .map(|name| (name.schema.clone(), key(&name.name, "btree")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Class {
    pub(super) name: String,
    pub(super) method: String,
    family: Name,
    input: Name,
    #[serde(default, skip_serializing_if = "super::is_false")]
    default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage: Option<Name>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    members: Vec<Member>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
}

impl Class {
    pub(super) fn changes_to(&self, desired: &Self) -> bool {
        self.owner != desired.owner && desired.owner.is_some()
            || self.comment != desired.comment
            || !self.same_definition(desired)
    }

    fn same_definition(&self, other: &Self) -> bool {
        self.family == other.family
            && self.input == other.input
            && self.default == other.default
            && self.storage == other.storage
            && self.members.len() == other.members.len()
            && member_map(&self.members) == member_map(&other.members)
    }

    fn create_sql(&self, schema: &str) -> String {
        let name = qualified(schema, &self.name);
        let method = ident(&self.method);
        let family = self.family.sql();
        let input = self.input.sql();
        let default = if self.default { " DEFAULT" } else { "" };
        let members = self
            .members
            .iter()
            .map(Member::add_sql)
            .chain(
                self.storage
                    .iter()
                    .map(|storage| format!("STORAGE {}", storage.sql())),
            )
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "CREATE OPERATOR CLASS {name}{default} FOR TYPE {input} USING {method} FAMILY {family} AS {members}"
        )
    }

    fn families(&self) -> impl Iterator<Item = (String, String)> + '_ {
        std::iter::once((&self.family, self.method.as_str()))
            .chain(
                self.members
                    .iter()
                    .filter_map(Member::sort_family)
                    .map(|name| (name, "btree")),
            )
            .map(|(name, method)| (name.schema.clone(), key(&name.name, method)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RelationUse {
    pub(super) relation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<String>,
    class: Name,
    method: String,
}

pub(super) fn key(name: &str, method: &str) -> String {
    format!("{} USING {}", ident(name), ident(method))
}

pub(super) fn identity(schema: &str, name: &str, method: &str) -> String {
    format!("{}.{}", ident(schema), key(name, method))
}

pub(super) fn attached_classes(ddl: &Ddl) -> BTreeSet<(String, String)> {
    ddl.schemas
        .values()
        .flat_map(|schema| &schema.operator_class_uses)
        .map(|usage| {
            (
                usage.class.schema.clone(),
                key(&usage.class.name, &usage.method),
            )
        })
        .collect()
}

pub(super) fn attached_families(ddl: &Ddl) -> BTreeSet<(String, String)> {
    ddl.schemas
        .values()
        .flat_map(|schema| schema.operator_classes.values().flat_map(Class::families))
        .collect()
}

pub(super) fn affected_indexes<'a>(before: &'a Ddl, after: &Ddl) -> BTreeSet<(&'a str, &'a str)> {
    let replaced: BTreeMap<_, BTreeSet<_>> = before
        .schemas
        .iter()
        .filter_map(|(schema, old)| {
            after.schemas.get(schema).map(|new| {
                (
                    schema.as_str(),
                    old.operator_classes
                        .iter()
                        .filter(|(key, class)| {
                            new.operator_classes
                                .get(*key)
                                .is_some_and(|desired| !class.same_definition(desired))
                        })
                        .map(|(key, _)| key.as_str())
                        .collect(),
                )
            })
        })
        .collect();
    before
        .schemas
        .iter()
        .flat_map(|(schema, contents)| {
            let replaced = &replaced;
            contents
                .operator_class_uses
                .iter()
                .filter_map(move |usage| {
                    let index = usage.index.as_deref()?;
                    replaced
                        .get(usage.class.schema.as_str())
                        .is_some_and(|classes| {
                            classes.contains(key(&usage.class.name, &usage.method).as_str())
                        })
                        .then_some((schema.as_str(), index))
                })
        })
        .collect()
}

impl Schema {
    pub(super) fn operator_access_methods(&self) -> impl Iterator<Item = &str> {
        self.operator_families
            .values()
            .map(|family| family.method.as_str())
            .chain(
                self.operator_classes
                    .values()
                    .map(|class| class.method.as_str()),
            )
    }

    pub(super) fn clear_operator_owners(&mut self) {
        for family in self.operator_families.values_mut() {
            family.owner = None;
        }
        for class in self.operator_classes.values_mut() {
            class.owner = None;
        }
    }
}

fn member_map(members: &[Member]) -> BTreeMap<(bool, i16, &Name, &Name), &Member> {
    members
        .iter()
        .map(|member| (member.identity(), member))
        .collect()
}

fn family_members(
    plan: &mut Plan,
    subject: Subject<'_>,
    name: &str,
    old: &[Member],
    new: &[Member],
    prune: bool,
) {
    let old = member_map(old);
    let new = member_map(new);
    let removed = old
        .iter()
        .filter(|(key, member)| new.get(*key) != Some(*member))
        .map(|(_, member)| member.drop_sql())
        .collect::<Vec<_>>();
    let added = new
        .iter()
        .filter(|(key, member)| old.get(*key) != Some(*member))
        .map(|(_, member)| member.add_sql())
        .collect::<Vec<_>>();
    if !removed.is_empty() {
        plan.remove(
            prune,
            14,
            subject,
            format!("ALTER OPERATOR FAMILY {name} DROP {}", removed.join(", ")),
        );
    }
    if !added.is_empty() {
        plan.push(
            67,
            subject,
            Action::Alter,
            format!("ALTER OPERATOR FAMILY {name} ADD {}", added.join(", ")),
        );
    }
}

fn options(
    plan: &mut Plan,
    subject: Subject<'_>,
    target: &str,
    old: (Option<&str>, Option<&str>),
    new: (Option<&str>, Option<&str>),
) {
    if old.0 != new.0 {
        let comment = new.0.map_or_else(|| "NULL".into(), literal);
        plan.push(
            94,
            subject,
            Action::Alter,
            format!("COMMENT ON {target} IS {comment}"),
        );
    }
    if let Some(owner) = new.1.filter(|owner| Some(*owner) != old.1) {
        let owner = ident(owner);
        plan.push(
            95,
            subject,
            Action::Alter,
            format!("ALTER {target} OWNER TO {owner}"),
        );
    }
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    for (schema, contents) in &ddl.schemas {
        for (key_text, family) in &contents.operator_families {
            if !valid_schema(schema)
                || family.name.is_empty()
                || family.method.is_empty()
                || *key_text != key(&family.name, &family.method)
                || !validate_members(&family.members)
                || family.owner.as_deref() == Some("")
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid operator family in {schema}: {key_text}"
                )));
            }
        }
        for (key_text, class) in &contents.operator_classes {
            if !valid_schema(schema)
                || class.name.is_empty()
                || class.method.is_empty()
                || *key_text != key(&class.name, &class.method)
                || !class.family.valid()
                || !class.input.valid()
                || class
                    .storage
                    .as_ref()
                    .is_some_and(|storage| !storage.valid())
                || !validate_members(&class.members)
                || class.members.is_empty() && class.storage.is_none()
                || class.owner.as_deref() == Some("")
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid operator class in {schema}: {key_text}"
                )));
            }
        }
    }
    Ok(())
}

fn family_drop(schema: &str, family: &Family) -> String {
    let name = identity(schema, &family.name, &family.method);
    let namespace = literal(schema);
    let family_name = literal(&family.name);
    let method = literal(&family.method);
    // PostgreSQL auto-drops classes belonging to their family, including
    // classes outside the current schema selection, even with RESTRICT.
    let body = format!("BEGIN
        IF EXISTS (
            SELECT 1 FROM pg_catalog.pg_opclass c
            JOIN pg_catalog.pg_opfamily f ON f.oid = c.opcfamily
            JOIN pg_catalog.pg_namespace n ON n.oid = f.opfnamespace
            JOIN pg_catalog.pg_am m ON m.oid = f.opfmethod
            WHERE n.nspname = {namespace} AND f.opfname = {family_name} AND m.amname = {method}
        ) THEN RAISE dependent_objects_still_exist USING MESSAGE = 'Operator family still contains an operator class';
        END IF;
        DROP OPERATOR FAMILY {name} RESTRICT;
    END");
    format!("DO {}", literal(&body))
}

pub(super) fn plan(plan: &mut Plan, schema: &str, old: &Schema, new: &Schema, prune: bool) {
    for (key, family) in &old.operator_families {
        if !new.operator_families.contains_key(key) {
            let subject = Subject::structural(Structural::OperatorFamily, schema, key);
            plan.remove(prune, 16, subject, family_drop(schema, family));
        }
    }
    for (key, family) in &new.operator_families {
        let subject = Subject::structural(Structural::OperatorFamily, schema, key);
        let name = identity(schema, &family.name, &family.method);
        let previous = old.operator_families.get(key);
        if previous.is_none() {
            plan.push(
                55,
                subject,
                Action::Create,
                format!("CREATE OPERATOR FAMILY {name}"),
            );
        }
        family_members(
            plan,
            subject,
            &name,
            previous.map_or(&[], |family| family.members.as_slice()),
            &family.members,
            prune,
        );
        options(
            plan,
            subject,
            &format!("OPERATOR FAMILY {name}"),
            (
                previous.and_then(|family| family.comment.as_deref()),
                previous.and_then(|family| family.owner.as_deref()),
            ),
            (family.comment.as_deref(), family.owner.as_deref()),
        );
    }

    for (key, class) in &old.operator_classes {
        if !new
            .operator_classes
            .get(key)
            .is_some_and(|desired| class.same_definition(desired))
        {
            let name = identity(schema, &class.name, &class.method);
            let subject = Subject::structural(Structural::OperatorClass, schema, key);
            plan.remove(
                prune,
                15,
                subject,
                format!("DROP OPERATOR CLASS {name} RESTRICT"),
            );
        }
    }
    for (key, class) in &new.operator_classes {
        let subject = Subject::structural(Structural::OperatorClass, schema, key);
        let previous = old
            .operator_classes
            .get(key)
            .filter(|old| old.same_definition(class));
        if previous.is_none() {
            plan.push(
                CLASS_ORDER,
                subject,
                Action::Create,
                class.create_sql(schema),
            );
        }
        let name = identity(schema, &class.name, &class.method);
        options(
            plan,
            subject,
            &format!("OPERATOR CLASS {name}"),
            (
                previous.and_then(|class| class.comment.as_deref()),
                previous.and_then(|class| class.owner.as_deref()),
            ),
            (class.comment.as_deref(), class.owner.as_deref()),
        );
    }
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<
    (
        BTreeMap<String, Family>,
        BTreeMap<String, Class>,
        BTreeSet<RelationUse>,
    ),
    DbAdminError,
> {
    let rows: Vec<(bool, Json<serde_json::Value>)> =
        sqlx::query_as(include_str!("operator_classes.sql"))
            .bind(schema)
            .fetch_all(&mut *connection)
            .await?;
    let mut families = BTreeMap::new();
    let mut classes = BTreeMap::new();
    for (is_class, Json(value)) in rows {
        if is_class {
            let class: Class = serde_json::from_value(value).map_err(|error| {
                DbAdminError::Plan(format!(
                    "Invalid PostgreSQL operator class metadata: {error}"
                ))
            })?;
            classes.insert(key(&class.name, &class.method), class);
        } else {
            let family: Family = serde_json::from_value(value).map_err(|error| {
                DbAdminError::Plan(format!(
                    "Invalid PostgreSQL operator family metadata: {error}"
                ))
            })?;
            families.insert(key(&family.name, &family.method), family);
        }
    }
    let usages: Vec<Json<RelationUse>> =
        sqlx::query_scalar(include_str!("operator_class_uses.sql"))
            .bind(schema)
            .fetch_all(connection)
            .await?;
    Ok((
        families,
        classes,
        usages.into_iter().map(|usage| usage.0).collect(),
    ))
}
