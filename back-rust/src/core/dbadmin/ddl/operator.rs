use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Plan,
    event::{Action, Structural, Subject},
    ident, literal, qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub(super) const INSTALL_ORDER: u8 = 39;

#[derive(Default)]
pub(super) struct Dependencies<'a> {
    pub(super) functions: BTreeSet<(&'a str, &'a str)>,
    pub(super) row_types: BTreeSet<(&'a str, &'a str)>,
}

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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Operator {
    pub(super) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<Name>,
    right: Name,
    function: Name,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commutator: Option<Name>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    negator: Option<Name>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restriction: Option<Name>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    join: Option<Name>,
    #[serde(default, skip_serializing_if = "is_false")]
    hashes: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    merges: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| b"+-*/<>=~!@#%^&|`?".contains(&byte))
        && !name.contains("--")
        && !name.contains("/*")
        && !matches!(name, "=>" | "!=")
        && (name.len() == 1
            || !name.ends_with(['+', '-'])
            || name.bytes().any(|byte| b"~!@#%^&|`?".contains(&byte)))
}

pub(super) fn qualified_name(schema: &str, name: &str) -> String {
    format!("{}.{name}", ident(schema))
}

fn signature(left: Option<&Name>, right: &Name) -> String {
    let left = left.map_or_else(|| "NONE".to_owned(), Name::sql);
    format!("({left}, {})", right.sql())
}

#[derive(Clone, Copy)]
enum Link {
    Commutator,
    Negator,
}

const LINKS: [Link; 2] = [Link::Commutator, Link::Negator];

impl Link {
    fn keyword(self) -> &'static str {
        match self {
            Self::Commutator => "COMMUTATOR",
            Self::Negator => "NEGATOR",
        }
    }

    fn referenced(self, operator: &Operator) -> Option<&Name> {
        match self {
            Self::Commutator => operator.commutator.as_ref(),
            Self::Negator => operator.negator.as_ref(),
        }
    }

    fn identity(self, operator: &Operator) -> Option<String> {
        let name = self.referenced(operator)?;
        let args = match self {
            Self::Commutator => signature(Some(&operator.right), operator.left.as_ref()?),
            Self::Negator => signature(operator.left.as_ref(), &operator.right),
        };
        Some(format!(
            "{}{args}",
            qualified_name(&name.schema, &name.name)
        ))
    }
}

impl Operator {
    fn valid(&self, schema: &str, key: &str) -> bool {
        key == self.key()
            && valid_name(&self.name)
            && self.left.as_ref().is_none_or(Name::valid)
            && self.right.valid()
            && self.function.valid()
            && self.restriction.as_ref().is_none_or(Name::valid)
            && self.join.as_ref().is_none_or(Name::valid)
            && LINKS.iter().all(|link| {
                link.referenced(self)
                    .is_none_or(|name| name.valid() && valid_name(&name.name))
            })
            && (self.left.is_some()
                || self.commutator.is_none()
                    && !self.hashes
                    && !self.merges
                    && self.restriction.is_none()
                    && self.join.is_none())
            && self
                .negator
                .as_ref()
                .is_none_or(|name| name.schema != schema || name.name != self.name)
            && self
                .owner
                .as_ref()
                .is_none_or(|owner| !owner.is_empty() && !owner.contains('\0'))
    }

    fn key(&self) -> String {
        format!(
            "{}{}",
            self.name,
            signature(self.left.as_ref(), &self.right)
        )
    }

    pub(super) fn identity(&self, schema: &str) -> String {
        format!("{}.{}", ident(schema), self.key())
    }

    pub(super) fn changes_to(&self, target: &Self) -> bool {
        let mut baseline = self.clone();
        if target.owner.is_none() {
            baseline.owner = None;
        }
        baseline != *target
    }

    fn replaces(&self, target: &Self) -> bool {
        self.function != target.function
            || self.hashes && !target.hashes
            || self.merges && !target.merges
            || LINKS.iter().any(|link| {
                let old = link.referenced(self);
                old.is_some() && old != link.referenced(target)
            })
    }

    fn planner_options(&self, current: Option<&Self>) -> Vec<String> {
        let mut options = Vec::new();
        for (keyword, target, previous) in [
            (
                "RESTRICT",
                self.restriction.as_ref(),
                current.and_then(|operator| operator.restriction.as_ref()),
            ),
            (
                "JOIN",
                self.join.as_ref(),
                current.and_then(|operator| operator.join.as_ref()),
            ),
        ] {
            if target != previous {
                let function = target.map_or_else(|| "NONE".to_owned(), Name::sql);
                options.push(format!("{keyword} = {function}"));
            }
        }
        if self.hashes && current.is_none_or(|operator| !operator.hashes) {
            options.push("HASHES".into());
        }
        if self.merges && current.is_none_or(|operator| !operator.merges) {
            options.push("MERGES".into());
        }
        options
    }

    fn create_sql(&self, schema: &str) -> String {
        let name = qualified_name(schema, &self.name);
        let mut options = vec![
            format!("FUNCTION = {}", self.function.sql()),
            format!("RIGHTARG = {}", self.right.sql()),
        ];
        if let Some(left) = &self.left {
            options.push(format!("LEFTARG = {}", left.sql()));
        }
        options.extend(self.planner_options(None));
        format!("CREATE OPERATOR {name} ({})", options.join(", "))
    }
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, Operator>, DbAdminError> {
    let rows: Vec<Json<Operator>> = sqlx::query_scalar(include_str!("operator.sql"))
        .bind(schema)
        .fetch_all(connection)
        .await?;
    Ok(rows
        .into_iter()
        .map(|Json(operator)| (operator.key(), operator))
        .collect())
}

fn drop_sql(name: &str, allowed: &BTreeSet<String>) -> String {
    let allowed = allowed
        .iter()
        .map(|name| literal(name))
        .collect::<Vec<_>>()
        .join(", ");
    // DROP OPERATOR disconnects reciprocal catalog links even with RESTRICT.
    // Reject that side effect for links outside the selected DDL.
    let sql = format!(
        "BEGIN
         IF EXISTS (
            SELECT FROM pg_operator base
            JOIN pg_operator partner
              ON (base.oprcom = partner.oid AND partner.oprcom = base.oid)
              OR (base.oprnegate = partner.oid AND partner.oprnegate = base.oid)
            WHERE base.oid = to_regoperator({}) AND partner.oid <> base.oid
              AND NOT EXISTS (
                SELECT FROM unnest(ARRAY[{allowed}]::text[]) AS allowed(name)
                WHERE partner.oid = to_regoperator(allowed.name)
              )
         ) THEN
            RAISE EXCEPTION 'Operator has a reciprocal link outside the DDL scope'
                USING ERRCODE = '2BP01';
         END IF;
         DROP OPERATOR {name} RESTRICT;
         END",
        literal(name),
    );
    format!("DO {}", literal(&sql))
}

pub(super) fn plan<'a>(
    before: &Ddl,
    after: &'a Ddl,
    prune: bool,
    plan: &mut Plan,
) -> Dependencies<'a> {
    let mut dependencies = Dependencies::default();
    for (schema, contents) in &after.schemas {
        for (key, operator) in &contents.operators {
            if !operator.valid(schema, key) {
                plan.blockers.push(format!(
                    "Invalid DDL operator definition in {schema}: {key}"
                ));
                return dependencies;
            }
        }
    }
    let current: BTreeMap<_, _> = before
        .schemas
        .iter()
        .filter(|(schema, _)| {
            after.schemas.contains_key(*schema) || after.remove_schemas.contains(*schema)
        })
        .flat_map(|(schema, contents)| {
            contents
                .operators
                .values()
                .map(move |operator| (operator.identity(schema), (schema.as_str(), operator)))
        })
        .collect();
    let desired: BTreeMap<_, _> = after
        .schemas
        .iter()
        .flat_map(|(schema, contents)| {
            contents
                .operators
                .values()
                .map(move |operator| (operator.identity(schema), (schema.as_str(), operator)))
        })
        .collect();

    for (name, (schema, old)) in &current {
        if desired
            .get(name)
            .is_some_and(|(_, target)| !old.replaces(target))
        {
            continue;
        }
        let subject = Subject::structural(Structural::Operator, schema, name);
        let linked = LINKS
            .iter()
            .filter_map(|link| link.identity(old))
            .filter(|identity| identity != name)
            .collect::<BTreeSet<_>>();
        if linked
            .iter()
            .any(|identity| !current.contains_key(identity))
        {
            plan.blockers.push(format!(
                "Operator {name} has a reciprocal link outside the DDL scope"
            ));
            continue;
        }
        let sql = drop_sql(name, &linked);
        plan.remove(prune, 16, subject, sql);
        for (partner, (partner_schema, _)) in linked
            .iter()
            .filter_map(|identity| current.get(identity).map(|operator| (identity, operator)))
            .filter(|_| prune)
        {
            plan.related_event(
                Subject::structural(Structural::Operator, partner_schema, partner),
                Action::Alter,
            );
        }
    }

    for (name, (schema, target)) in &desired {
        let subject = Subject::structural(Structural::Operator, schema, name);
        let current = current.get(name).map(|(_, operator)| *operator);
        let existing = current.filter(|operator| !operator.replaces(target));
        if existing.is_none() {
            dependencies.functions.extend(
                std::iter::once(&target.function)
                    .chain(&target.restriction)
                    .chain(&target.join)
                    .map(|function| (function.schema.as_str(), function.name.as_str())),
            );
            dependencies.row_types.extend(
                target
                    .left
                    .iter()
                    .chain(std::iter::once(&target.right))
                    .filter_map(|typ| {
                        after
                            .schemas
                            .get(&typ.schema)
                            .is_some_and(|schema| schema.tables.contains_key(&typ.name))
                            .then_some((typ.schema.as_str(), typ.name.as_str()))
                    }),
            );
            plan.push(
                INSTALL_ORDER,
                subject,
                Action::Create,
                target.create_sql(schema),
            );
        } else {
            let options = target.planner_options(existing);
            if !options.is_empty() {
                plan.push(
                    54,
                    subject,
                    Action::Alter,
                    format!("ALTER OPERATOR {name} SET ({})", options.join(", ")),
                );
            }
        }
        for link in LINKS {
            let Some(reference) = link.referenced(target) else {
                continue;
            };
            if existing.is_some_and(|operator| link.referenced(operator) == Some(reference)) {
                continue;
            }
            let Some(partner) = link.identity(target) else {
                continue;
            };
            if !desired.get(&partner).is_some_and(|(_, operator)| {
                link.identity(operator).as_deref() == Some(name.as_str())
            }) {
                plan.blockers.push(format!(
                    "Operator {name} requires reciprocal {} {partner} in the DDL scope",
                    link.keyword(),
                ));
                continue;
            }
            let operand = qualified_name(&reference.schema, &reference.name);
            plan.push(
                54,
                subject,
                Action::Alter,
                format!(
                    "ALTER OPERATOR {name} SET ({} = OPERATOR({operand}))",
                    link.keyword()
                ),
            );
            if partner != *name {
                plan.related_event(
                    Subject::structural(Structural::Operator, &reference.schema, &partner),
                    Action::Alter,
                );
            }
        }
        if target.comment.as_ref() != existing.and_then(|operator| operator.comment.as_ref()) {
            let comment = target
                .comment
                .as_deref()
                .map_or_else(|| "NULL".into(), literal);
            plan.push(
                83,
                subject,
                Action::Alter,
                format!("COMMENT ON OPERATOR {name} IS {comment}"),
            );
        }
        if let Some(owner) = target
            .owner
            .as_ref()
            .or_else(|| current.and_then(|operator| operator.owner.as_ref()))
            && Some(owner) != existing.and_then(|operator| operator.owner.as_ref())
        {
            plan.push(
                87,
                subject,
                Action::Alter,
                format!("ALTER OPERATOR {name} OWNER TO {}", ident(owner)),
            );
        }
    }
    dependencies
}
