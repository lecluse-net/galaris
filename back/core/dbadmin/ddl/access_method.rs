use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Kind, Schema,
    event::{Action, Structural, Subject},
    ident, literal,
    plan::Plan,
    qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub(super) const HANDLER_ORDER: u8 = 32;
pub(super) const INSTALL_ORDER: u8 = 34;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Selection {
    Default,
    Name(String),
}

impl Selection {
    pub(super) fn valid(&self, partitioned: bool) -> bool {
        match self {
            Self::Default => partitioned,
            Self::Name(name) => valid_name(name),
        }
    }

    pub(super) fn clause(&self) -> String {
        match self {
            Self::Default => String::new(),
            Self::Name(name) => using(name),
        }
    }

    pub(super) fn sql(&self) -> String {
        match self {
            Self::Default => "DEFAULT".into(),
            Self::Name(name) => ident(name),
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Default => None,
            Self::Name(name) => Some(name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Type {
    Table,
    Index,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Handler {
    schema: String,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AccessMethod {
    kind: Type,
    handler: Handler,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
}

impl AccessMethod {
    fn create_sql(&self, name: &str) -> String {
        let kind = match self.kind {
            Type::Table => "TABLE",
            Type::Index => "INDEX",
        };
        let handler = qualified(&self.handler.schema, &self.handler.name);
        format!(
            "CREATE ACCESS METHOD {} TYPE {kind} HANDLER {handler}",
            ident(name)
        )
    }

    fn same_definition(&self, other: &Self) -> bool {
        self.kind == other.kind && self.handler == other.handler
    }

    pub(super) fn has_handler(&self, schemas: &BTreeMap<String, Schema>) -> bool {
        schemas.get(&self.handler.schema).is_some_and(|schema| {
            schema.objects.values().any(|object| {
                object.kind == Kind::Function
                    && object.name == self.handler.name
                    && object.identity_arguments.as_deref() == Some("internal")
            })
        })
    }
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 63 && !name.contains('\0')
}

pub(super) fn using(name: &str) -> String {
    format!(" USING {}", ident(name))
}

pub(super) fn references(schemas: &BTreeMap<String, Schema>) -> BTreeSet<&str> {
    schemas
        .values()
        .flat_map(|schema| {
            schema
                .tables
                .values()
                .filter_map(|table| table.access_method.as_ref().and_then(Selection::name))
                .chain(
                    schema
                        .objects
                        .values()
                        .filter_map(|object| object.access_method.as_deref()),
                )
                .chain(schema.operator_access_methods())
        })
        .collect()
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    if ddl.access_methods.iter().any(|(name, method)| {
        !valid_name(name)
            || !valid_name(&method.handler.name)
            || !valid_name(&method.handler.schema)
            || !valid_schema(&method.handler.schema) && method.handler.schema != "pg_catalog"
            || method
                .comment
                .as_ref()
                .is_some_and(|comment| comment.contains('\0'))
            || ddl.remove_access_methods.contains(name)
    }) || ddl
        .remove_access_methods
        .iter()
        .any(|name| !valid_name(name))
    {
        return Err(DbAdminError::Message(
            "Invalid or conflicting PostgreSQL access method declarations",
        ));
    }
    Ok(())
}

pub(super) fn validate_restore(before: &Ddl, archived: &Ddl) -> Result<(), DbAdminError> {
    for (name, method) in &archived.access_methods {
        if before
            .access_methods
            .get(name)
            .is_some_and(|current| current != method)
        {
            return Err(DbAdminError::Plan(format!(
                "Existing access method {} differs from the backup",
                ident(name)
            )));
        }
    }
    Ok(())
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, AccessMethod>, DbAdminError> {
    let rows: Vec<(String, Json<AccessMethod>)> = sqlx::query_as(
        "SELECT a.amname::text, jsonb_build_object(
            'kind', CASE a.amtype WHEN 't' THEN 'table' WHEN 'i' THEN 'index' END,
            'handler', jsonb_build_object('schema', n.nspname, 'name', p.proname),
            'comment', obj_description(a.oid, 'pg_am'))
         FROM pg_am a JOIN pg_proc p ON p.oid = a.amhandler
         JOIN pg_namespace n ON n.oid = p.pronamespace
         WHERE a.oid >= 16384
           AND NOT EXISTS (
               SELECT FROM pg_depend d WHERE d.classid = 'pg_am'::regclass
               AND d.objid = a.oid AND d.deptype = 'e'
           )",
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(method))| (name, method))
        .collect())
}

pub(super) async fn relation_objects(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, String>, DbAdminError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, a.amname::text
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_am a ON a.oid = c.relam
         WHERE n.nspname = $1 AND (c.relkind = 'm' OR c.relkind IN ('i', 'I') AND a.oid >= 16384)",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows.into_iter().collect())
}

pub(super) fn plan<'a>(
    before: &Ddl,
    after: &'a Ddl,
    prune: bool,
    plan: &mut Plan,
) -> BTreeSet<(&'a str, &'a str)> {
    let mut handlers = BTreeSet::new();
    for (name, target) in &after.access_methods {
        let subject = Subject::structural(Structural::AccessMethod, "pg_catalog", name);
        let current = before.access_methods.get(name);
        let replaces = current.is_some_and(|method| !method.same_definition(target));
        if replaces && !prune {
            plan.blockers.push(format!(
                "Replacing access method {} requires --prune",
                ident(name)
            ));
            continue;
        }
        let sql_name = ident(name);
        if replaces || current.is_none() {
            handlers.insert((target.handler.schema.as_str(), target.handler.name.as_str()));
            let create = target.create_sql(name);
            if replaces {
                let drop_sql = literal(&format!("DROP ACCESS METHOD {sql_name} RESTRICT"));
                let create_sql = literal(&create);
                let block = format!("BEGIN EXECUTE {drop_sql}; EXECUTE {create_sql}; END");
                plan.push(
                    INSTALL_ORDER,
                    subject,
                    Action::Alter,
                    format!("DO {}", literal(&block)),
                );
            } else {
                plan.push(INSTALL_ORDER, subject, Action::Create, create);
            }
        }
        let previous_comment = current
            .filter(|_| !replaces)
            .and_then(|method| method.comment.as_deref());
        if target.comment.as_deref() != previous_comment {
            let comment = target
                .comment
                .as_deref()
                .map_or_else(|| "NULL".into(), literal);
            plan.push(
                84,
                subject,
                Action::Alter,
                format!("COMMENT ON ACCESS METHOD {sql_name} IS {comment}"),
            );
        }
    }
    for name in &after.remove_access_methods {
        if before.access_methods.contains_key(name) {
            let subject = Subject::structural(Structural::AccessMethod, "pg_catalog", name);
            plan.remove(
                prune,
                22,
                subject,
                format!("DROP ACCESS METHOD {} RESTRICT", ident(name)),
            );
        }
    }
    handlers
}
