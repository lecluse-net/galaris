use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Kind, Object, Plan, Schema,
    event::{Action, Structural, Subject},
    ident, literal, qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub(super) const FUNCTION_ORDER: u8 = 48;
pub(super) const INSTALL_ORDER: u8 = 49;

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
        valid_name(&self.name)
            && (valid_schema(&self.schema)
                || matches!(self.schema.as_str(), "pg_catalog" | "information_schema"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    data_type: Name,
    pub(super) language: String,
}

impl Identity {
    pub(super) fn key(&self) -> String {
        format!(
            "{} LANGUAGE {}",
            self.data_type.sql(),
            ident(&self.language)
        )
    }

    pub(super) fn user_schemas(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.data_type.schema.as_str()).filter(|schema| valid_schema(schema))
    }

    fn valid(&self) -> bool {
        self.data_type.valid() && valid_name(&self.language)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transform {
    pub(super) identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_sql: Option<Name>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to_sql: Option<Name>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language_extension: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    before_install: BTreeSet<Routine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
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
        valid_schema(&self.schema) && valid_name(&self.name) && !self.arguments.contains('\0')
    }

    fn matches(&self, schema: &str, object: &Object) -> bool {
        self.schema == schema
            && self.name == object.name
            && matches!(object.kind, Kind::Function | Kind::Procedure)
            && object.identity_arguments.as_deref() == Some(self.arguments.as_str())
    }
}

#[derive(Default)]
pub(super) struct Prerequisites<'a> {
    converters: BTreeSet<(&'a str, &'a str)>,
    routines: BTreeSet<&'a Routine>,
}

impl Prerequisites<'_> {
    pub(super) fn contains(&self, schema: &str, object: &Object) -> bool {
        self.routines
            .iter()
            .any(|routine| routine.matches(schema, object))
            || object.kind == Kind::Function
                && object.identity_arguments.as_deref() == Some("internal")
                && self.converters.contains(&(schema, object.name.as_str()))
    }
}

impl Transform {
    fn functions(&self) -> impl Iterator<Item = &Name> {
        self.from_sql.iter().chain(self.to_sql.iter())
    }

    pub(super) fn user_schemas(&self) -> impl Iterator<Item = &str> {
        self.identity.user_schemas().chain(
            self.functions()
                .map(|function| function.schema.as_str())
                .filter(|schema| valid_schema(schema)),
        )
    }

    fn valid(&self) -> bool {
        self.identity.valid()
            && (self.from_sql.is_some() || self.to_sql.is_some())
            && self.functions().all(Name::valid)
            && self.language_extension.as_deref().is_none_or(valid_name)
            && self.before_install.iter().all(Routine::valid)
            && self
                .comment
                .as_deref()
                .is_none_or(|comment| !comment.contains('\0'))
    }

    fn install(&self, replace: bool) -> String {
        let clauses = [("FROM", &self.from_sql), ("TO", &self.to_sql)]
            .into_iter()
            .filter_map(|(direction, function)| {
                function.as_ref().map(|routine| {
                    format!(
                        "{direction} SQL WITH FUNCTION {}(pg_catalog.internal)",
                        routine.sql()
                    )
                })
            })
            .collect::<Vec<_>>()
            .join(", ");
        let replace = if replace { " OR REPLACE" } else { "" };
        format!(
            "CREATE{replace} TRANSFORM FOR {} ({clauses})",
            self.identity.key()
        )
    }

    pub(super) fn retain_routines(&mut self, schemas: &BTreeMap<String, Schema>) {
        self.before_install.retain(|routine| {
            schemas.get(&routine.schema).is_some_and(|schema| {
                schema
                    .objects
                    .values()
                    .any(|object| routine.matches(&routine.schema, object))
            })
        });
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('\0')
}

pub(super) fn within(transform: &Transform, schemas: &BTreeMap<String, Schema>) -> bool {
    let mut scoped = transform.user_schemas().peekable();
    scoped.peek().is_some() && scoped.all(|schema| schemas.contains_key(schema))
}

pub(super) fn archive_language_within(transform: &Transform, ddl: &Ddl) -> bool {
    let language = transform.identity.language.as_str();
    matches!(language, "internal" | "c" | "sql" | "plpgsql")
        || ddl.languages.contains_key(language)
        || transform
            .language_extension
            .as_ref()
            .is_some_and(|extension| {
                ddl.schemas.values().any(|schema| {
                    schema
                        .objects
                        .values()
                        .any(|object| object.kind == Kind::Extension && object.name == *extension)
                })
            })
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    if ddl.transforms.iter().any(|(key, transform)| {
        key != &transform.identity.key()
            || !transform.valid()
            || ddl.remove_transforms.contains(&transform.identity)
    }) || ddl
        .remove_transforms
        .iter()
        .any(|identity| !identity.valid())
    {
        return Err(DbAdminError::Message(
            "Invalid or conflicting PostgreSQL TRANSFORM declarations",
        ));
    }
    Ok(())
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, Transform>, DbAdminError> {
    let rows: Vec<Json<Transform>> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'identity', jsonb_build_object(
                'data_type', jsonb_build_object('schema', tn.nspname, 'name', t.typname),
                'language', l.lanname),
            'from_sql', CASE WHEN f.oid IS NOT NULL THEN
                jsonb_build_object('schema', fn.nspname, 'name', f.proname) END,
            'to_sql', CASE WHEN r.oid IS NOT NULL THEN
                jsonb_build_object('schema', rn.nspname, 'name', r.proname) END,
            'language_extension', language_extension.extname,
            'comment', obj_description(tr.oid, 'pg_transform'))
         FROM pg_transform tr
         JOIN pg_type t ON t.oid = tr.trftype
         JOIN pg_namespace tn ON tn.oid = t.typnamespace
         JOIN pg_language l ON l.oid = tr.trflang
         LEFT JOIN pg_depend lang_dep ON lang_dep.classid = 'pg_language'::regclass
            AND lang_dep.objid = l.oid AND lang_dep.refclassid = 'pg_extension'::regclass
            AND lang_dep.deptype = 'e'
         LEFT JOIN pg_extension language_extension ON language_extension.oid = lang_dep.refobjid
         LEFT JOIN pg_proc f ON f.oid = tr.trffromsql
         LEFT JOIN pg_namespace fn ON fn.oid = f.pronamespace
         LEFT JOIN pg_proc r ON r.oid = tr.trftosql
         LEFT JOIN pg_namespace rn ON rn.oid = r.pronamespace
         WHERE tr.oid >= 16384
         AND tn.nspname !~ '^pg_(temp|toast)'
         AND NOT EXISTS (
            SELECT FROM pg_depend d WHERE d.classid = 'pg_transform'::regclass
            AND d.objid = tr.oid AND d.refclassid = 'pg_extension'::regclass AND d.deptype = 'e'
         )",
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|Json(transform)| (transform.identity.key(), transform))
        .collect())
}

pub(super) async fn inspect_routine_order(
    connection: &mut PgConnection,
    schema: &str,
    transforms: &mut BTreeMap<String, Transform>,
) -> Result<(), DbAdminError> {
    if transforms.is_empty() {
        return Ok(());
    }
    // PostgreSQL records implicit dependencies when it creates a routine.
    // Retain routines that already existed when a matching transform was installed.
    let rows = sqlx::query_as::<_, (String, String, Json<Identity>)>(
        "SELECT p.proname::text, oidvectortypes(p.proargtypes),
            jsonb_build_object(
                'data_type', jsonb_build_object('schema', tn.nspname, 'name', t.typname),
                'language', l.lanname)
         FROM pg_transform tr
         JOIN pg_type t ON t.oid = tr.trftype
         JOIN pg_namespace tn ON tn.oid = t.typnamespace
         JOIN pg_language l ON l.oid = tr.trflang
         JOIN pg_proc p ON p.prolang = tr.trflang AND (
            p.prorettype = tr.trftype
            OR tr.trftype = ANY(coalesce(p.proallargtypes, p.proargtypes::oid[])))
         JOIN pg_namespace pn ON pn.oid = p.pronamespace
         WHERE pn.nspname = $1 AND p.prokind IN ('f', 'p') AND NOT EXISTS (
            SELECT FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass
            AND d.objid = p.oid AND d.refclassid = 'pg_transform'::regclass AND d.refobjid = tr.oid
         )",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    for (name, arguments, Json(identity)) in rows {
        if let Some(transform) = transforms.get_mut(&identity.key()) {
            transform.before_install.insert(Routine {
                schema: schema.to_owned(),
                name,
                arguments,
            });
        }
    }
    Ok(())
}

pub(super) async fn check_backup_dependencies(
    connection: &mut PgConnection,
    known: &BTreeSet<String>,
    ddl: &Ddl,
) -> Result<(), DbAdminError> {
    if known.iter().all(|key| ddl.transforms.contains_key(key)) {
        return Ok(());
    }
    for (schema, contents) in &ddl.schemas {
        let routines: BTreeSet<_> = contents
            .objects
            .values()
            .filter(|object| matches!(object.kind, Kind::Function | Kind::Procedure))
            .filter_map(|object| {
                Some((object.name.as_str(), object.identity_arguments.as_deref()?))
            })
            .collect();
        if routines.is_empty() {
            continue;
        }
        super::search_path(connection, schema).await?;
        let dependencies = sqlx::query_as::<_, (String, String, Json<Identity>)>(
            "SELECT p.proname::text, oidvectortypes(p.proargtypes),
                jsonb_build_object(
                    'data_type', jsonb_build_object('schema', tn.nspname, 'name', t.typname),
                    'language', l.lanname)
             FROM pg_proc p
             JOIN pg_namespace pn ON pn.oid = p.pronamespace
             JOIN pg_depend d ON d.classid = 'pg_proc'::regclass AND d.objid = p.oid
                AND d.refclassid = 'pg_transform'::regclass
             JOIN pg_transform tr ON tr.oid = d.refobjid
             JOIN pg_type t ON t.oid = tr.trftype
             JOIN pg_namespace tn ON tn.oid = t.typnamespace
             JOIN pg_language l ON l.oid = tr.trflang
             WHERE pn.nspname = $1
             ORDER BY p.proname, oidvectortypes(p.proargtypes), tn.nspname, t.typname, l.lanname",
        )
        .bind(schema)
        .fetch_all(&mut *connection)
        .await?;
        for (name, arguments, Json(identity)) in dependencies {
            let key = identity.key();
            if known.contains(&key)
                && !ddl.transforms.contains_key(&key)
                && routines.contains(&(name.as_str(), arguments.as_str()))
            {
                return Err(DbAdminError::Plan(format!(
                    "Backup routine {}({arguments}) requires TRANSFORM FOR {key} outside the backup scope",
                    qualified(schema, &name),
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn plan<'a>(
    before: &Ddl,
    after: &'a Ddl,
    prune: bool,
    plan: &mut Plan,
) -> Prerequisites<'a> {
    for identity in &after.remove_transforms {
        let key = identity.key();
        if before.transforms.contains_key(&key) {
            plan.remove(
                prune,
                18,
                Subject::structural(Structural::Transform, "pg_catalog", &key),
                format!("DROP TRANSFORM FOR {key} RESTRICT"),
            );
        }
    }
    let mut prerequisites = Prerequisites::default();
    for (key, target) in &after.transforms {
        let subject = Subject::structural(Structural::Transform, "pg_catalog", key);
        let current = before.transforms.get(key);
        if current.is_none_or(|old| old.from_sql != target.from_sql || old.to_sql != target.to_sql)
        {
            prerequisites.converters.extend(
                target
                    .functions()
                    .map(|routine| (routine.schema.as_str(), routine.name.as_str())),
            );
            if current.is_none() {
                prerequisites.routines.extend(&target.before_install);
            }
            let action = if current.is_some() {
                Action::Alter
            } else {
                Action::Create
            };
            plan.push(
                INSTALL_ORDER,
                subject,
                action,
                target.install(current.is_some()),
            );
        }
        if current.and_then(|old| old.comment.as_ref()) != target.comment.as_ref() {
            let comment = target
                .comment
                .as_deref()
                .map(literal)
                .unwrap_or_else(|| "NULL".into());
            plan.push(
                84,
                subject,
                Action::Alter,
                format!("COMMENT ON TRANSFORM FOR {key} IS {comment}"),
            );
        }
    }
    prerequisites
}
