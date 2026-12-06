use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Plan, Schema,
    event::{Action, Structural, Subject},
    literal, qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub(super) const INSTALL_ORDER: u8 = 39;

#[derive(Default)]
pub(super) struct Dependencies<'a> {
    pub(super) functions: BTreeSet<(&'a str, &'a str)>,
    pub(super) row_types: BTreeSet<(&'a str, &'a str)>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TypeName {
    schema: String,
    name: String,
}

impl TypeName {
    fn sql(&self) -> String {
        qualified(&self.schema, &self.name)
    }

    fn valid(&self) -> bool {
        !self.name.is_empty()
            && (valid_schema(&self.schema)
                || matches!(self.schema.as_str(), "pg_catalog" | "information_schema"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    source: TypeName,
    target: TypeName,
}

impl Identity {
    pub(super) fn key(&self) -> String {
        format!("{} AS {}", self.source.sql(), self.target.sql())
    }

    pub(super) fn user_schemas(&self) -> impl Iterator<Item = &str> {
        [&self.source.schema, &self.target.schema]
            .into_iter()
            .map(String::as_str)
            .filter(|name| valid_schema(name))
    }

    fn valid(&self) -> bool {
        self.source.valid() && self.target.valid()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Method {
    Function {
        schema: String,
        name: String,
        arguments: Vec<TypeName>,
    },
    Binary,
    InOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Context {
    Explicit,
    Assignment,
    Implicit,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cast {
    pub(super) identity: Identity,
    method: Method,
    context: Context,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
}

impl Cast {
    pub(super) fn user_schemas(&self) -> impl Iterator<Item = &str> {
        let function = match &self.method {
            Method::Function {
                schema, arguments, ..
            } => Some(
                std::iter::once(schema.as_str())
                    .chain(arguments.iter().map(|arg| arg.schema.as_str())),
            ),
            _ => None,
        };
        self.identity.user_schemas().chain(
            function
                .into_iter()
                .flatten()
                .filter(|name| valid_schema(name)),
        )
    }

    fn valid(&self) -> bool {
        self.identity.valid()
            && match &self.method {
                Method::Function {
                    schema,
                    name,
                    arguments,
                } => {
                    !name.is_empty()
                        && (valid_schema(schema)
                            || matches!(schema.as_str(), "pg_catalog" | "information_schema"))
                        && (1..=3).contains(&arguments.len())
                        && (self.identity.source != self.identity.target || arguments.len() > 1)
                        && arguments.iter().all(TypeName::valid)
                }
                _ => self.identity.source != self.identity.target,
            }
    }

    fn same_definition(&self, other: &Self) -> bool {
        self.method == other.method && self.context == other.context
    }

    fn create_sql(&self, key: &str) -> String {
        let method = match &self.method {
            Method::Function {
                schema,
                name,
                arguments,
            } => format!(
                "WITH FUNCTION {}({})",
                qualified(schema, name),
                arguments
                    .iter()
                    .map(TypeName::sql)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Method::Binary => "WITHOUT FUNCTION".into(),
            Method::InOut => "WITH INOUT".into(),
        };
        let context = match self.context {
            Context::Explicit => "",
            Context::Assignment => " AS ASSIGNMENT",
            Context::Implicit => " AS IMPLICIT",
        };
        format!("CREATE CAST ({key}) {method}{context}")
    }
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    if ddl.casts.iter().any(|(key, cast)| {
        key != &cast.identity.key() || !cast.valid() || ddl.remove_casts.contains(&cast.identity)
    }) || ddl.remove_casts.iter().any(|identity| !identity.valid())
    {
        return Err(DbAdminError::Message(
            "Invalid or conflicting PostgreSQL CAST declarations",
        ));
    }
    Ok(())
}

pub(super) fn within(cast: &Cast, schemas: &BTreeMap<String, Schema>) -> bool {
    let mut scoped = cast.user_schemas().peekable();
    scoped.peek().is_some() && scoped.all(|schema| schemas.contains_key(schema))
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, Cast>, DbAdminError> {
    let rows: Vec<Json<Cast>> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'identity', jsonb_build_object(
                'source', jsonb_build_object('schema', src_ns.nspname, 'name', src.typname),
                'target', jsonb_build_object('schema', dst_ns.nspname, 'name', dst.typname)),
            'method', CASE c.castmethod
                WHEN 'b' THEN jsonb_build_object('kind', 'binary')
                WHEN 'i' THEN jsonb_build_object('kind', 'in-out')
                WHEN 'f' THEN jsonb_build_object(
                    'kind', 'function', 'schema', fn_ns.nspname, 'name', fn.proname,
                    'arguments', (SELECT jsonb_agg(
                        jsonb_build_object('schema', arg_ns.nspname, 'name', arg.typname) ORDER BY a.position)
                        FROM unnest(fn.proargtypes) WITH ORDINALITY AS a(oid, position)
                        JOIN pg_type arg ON arg.oid = a.oid
                        JOIN pg_namespace arg_ns ON arg_ns.oid = arg.typnamespace))
                END,
            'context', CASE c.castcontext
                WHEN 'e' THEN 'explicit' WHEN 'a' THEN 'assignment' WHEN 'i' THEN 'implicit' END,
            'comment', obj_description(c.oid, 'pg_cast'))
        FROM pg_cast c
        JOIN pg_type src ON src.oid = c.castsource
        JOIN pg_namespace src_ns ON src_ns.oid = src.typnamespace
        JOIN pg_type dst ON dst.oid = c.casttarget
        JOIN pg_namespace dst_ns ON dst_ns.oid = dst.typnamespace
        LEFT JOIN pg_proc fn ON fn.oid = c.castfunc
        LEFT JOIN pg_namespace fn_ns ON fn_ns.oid = fn.pronamespace
        WHERE c.oid >= 16384
        AND src_ns.nspname !~ '^pg_(temp|toast)' AND dst_ns.nspname !~ '^pg_(temp|toast)'
        AND NOT EXISTS (
            SELECT FROM pg_depend d WHERE d.classid = 'pg_cast'::regclass
            -- CREATE TYPE AS RANGE installs its range-to-multirange cast.
            AND d.objid = c.oid AND d.deptype IN ('e', 'i')
        )",
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|Json(cast)| (cast.identity.key(), cast))
        .collect())
}

pub(super) fn plan<'a>(
    before: &Ddl,
    after: &'a Ddl,
    prune: bool,
    plan: &mut Plan,
) -> Dependencies<'a> {
    let mut dependencies = Dependencies::default();
    for (key, target) in &after.casts {
        let subject = Subject::structural(Structural::Cast, "pg_catalog", key);
        let current = before.casts.get(key);
        let replaces = current.is_some_and(|cast| !cast.same_definition(target));
        if replaces && !prune {
            plan.blockers
                .push(format!("Replacing CAST ({key}) requires --prune"));
            continue;
        }
        if replaces || current.is_none() {
            let arguments = if let Method::Function {
                schema,
                name,
                arguments,
            } = &target.method
            {
                dependencies
                    .functions
                    .insert((schema.as_str(), name.as_str()));
                arguments.as_slice()
            } else {
                &[]
            };
            for name in [&target.identity.source, &target.identity.target]
                .into_iter()
                .chain(arguments)
            {
                if after
                    .schemas
                    .get(&name.schema)
                    .is_some_and(|schema| schema.tables.contains_key(&name.name))
                {
                    dependencies
                        .row_types
                        .insert((name.schema.as_str(), name.name.as_str()));
                }
            }
            let create = target.create_sql(key);
            if replaces {
                // Keep replacement atomic so a failed creation preserves the
                // old method and its comment.
                let mut commands = format!(
                    "BEGIN EXECUTE {}; EXECUTE {};",
                    literal(&format!("DROP CAST ({key}) RESTRICT")),
                    literal(&create),
                );
                if let Some(comment) = target.comment.as_deref() {
                    commands.push_str(&format!(
                        " EXECUTE {};",
                        literal(&format!("COMMENT ON CAST ({key}) IS {}", literal(comment))),
                    ));
                }
                commands.push_str(" END");
                plan.push(
                    INSTALL_ORDER,
                    subject,
                    Action::Alter,
                    format!("DO {}", literal(&commands)),
                );
            } else {
                plan.push(INSTALL_ORDER, subject, Action::Create, create);
            }
        }
        if !replaces && current.and_then(|cast| cast.comment.as_ref()) != target.comment.as_ref() {
            let comment = target
                .comment
                .as_deref()
                .map(literal)
                .unwrap_or_else(|| "NULL".into());
            plan.push(
                84,
                subject,
                Action::Alter,
                format!("COMMENT ON CAST ({key}) IS {comment}"),
            );
        }
    }
    for identity in &after.remove_casts {
        let key = identity.key();
        if before.casts.contains_key(&key) {
            let subject = Subject::structural(Structural::Cast, "pg_catalog", &key);
            plan.remove(prune, 16, subject, format!("DROP CAST ({key}) RESTRICT"));
        }
    }
    dependencies
}
