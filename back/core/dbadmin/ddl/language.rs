use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Kind, Schema, acl,
    event::{Action, Structural, Subject},
    ident, literal,
    plan::Plan,
    qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub(super) const HANDLER_ORDER: u8 = 36;
pub(super) const INSTALL_ORDER: u8 = 37;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Language {
    #[serde(default)]
    trusted: bool,
    handler: Function,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inline: Option<Function>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    validator: Option<Function>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grants: Option<BTreeSet<acl::Grant>>,
    comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Function {
    schema: String,
    name: String,
}

impl Function {
    fn valid(&self) -> bool {
        (self.schema == "pg_catalog" || valid_schema(&self.schema))
            && valid_identifier(&self.schema)
            && valid_identifier(&self.name)
    }

    fn sql(&self) -> String {
        qualified(&self.schema, &self.name)
    }
}

fn valid_identifier(name: &str) -> bool {
    !name.is_empty() && !name.contains('\0')
}

impl Language {
    fn functions(&self) -> impl Iterator<Item = (&Function, &'static str)> {
        std::iter::once((&self.handler, ""))
            .chain(self.inline.as_ref().map(|routine| (routine, "internal")))
            .chain(self.validator.as_ref().map(|routine| (routine, "oid")))
    }

    fn valid(&self) -> bool {
        self.functions().all(|(routine, _)| routine.valid())
            && self.owner.as_deref().is_none_or(valid_identifier)
            && self
                .comment
                .as_deref()
                .is_none_or(|comment| !comment.contains('\0'))
            && self.grants.as_ref().is_none_or(|grants| {
                self.owner.as_ref().is_some_and(|owner| {
                    acl::valid(grants, owner)
                        && grants.iter().all(|grant| {
                            valid_identifier(&grant.grantor)
                                && grant.grantee.as_deref().is_none_or(valid_identifier)
                                && grant.privilege == Some(acl::Privilege::Usage)
                        })
                })
            })
    }

    fn same_functions(&self, desired: &Self) -> bool {
        self.handler == desired.handler
            && self.inline == desired.inline
            && self.validator == desired.validator
    }

    fn install(&self, name: &str, replace: bool, trusted: bool) -> String {
        let replace = if replace { " OR REPLACE" } else { "" };
        let trusted = if trusted { " TRUSTED" } else { "" };
        let mut sql = format!(
            "CREATE{replace}{trusted} LANGUAGE {name} HANDLER {}",
            self.handler.sql(),
        );
        if let Some(inline) = &self.inline {
            sql.push_str(&format!(" INLINE {}", inline.sql()));
        }
        if let Some(validator) = &self.validator {
            sql.push_str(&format!(" VALIDATOR {}", validator.sql()));
        }
        sql
    }
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, Language>, DbAdminError> {
    let grants = acl::catalog_grants("coalesce(l.lanacl, acldefault('l', l.lanowner))");
    let rows = sqlx::query_as::<_, (String, Json<Language>)>(sqlx::AssertSqlSafe(format!(
        "SELECT l.lanname::text, jsonb_build_object(
            'trusted', l.lanpltrusted,
            'handler', jsonb_build_object('schema', hn.nspname, 'name', h.proname),
            'inline', CASE WHEN i.oid IS NOT NULL THEN
                jsonb_build_object('schema', ins.nspname, 'name', i.proname) END,
            'validator', CASE WHEN v.oid IS NOT NULL THEN
                jsonb_build_object('schema', vn.nspname, 'name', v.proname) END,
            'owner', pg_get_userbyid(l.lanowner),
            'grants', CASE WHEN l.lanpltrusted OR l.lanacl IS NOT NULL THEN {grants} END,
            'comment', obj_description(l.oid, 'pg_language')
         )
         FROM pg_language l
         JOIN pg_proc h ON h.oid = l.lanplcallfoid
         JOIN pg_namespace hn ON hn.oid = h.pronamespace
         LEFT JOIN pg_proc i ON i.oid = l.laninline
         LEFT JOIN pg_namespace ins ON ins.oid = i.pronamespace
         LEFT JOIN pg_proc v ON v.oid = l.lanvalidator
         LEFT JOIN pg_namespace vn ON vn.oid = v.pronamespace
         WHERE l.lanispl AND l.oid >= 16384
         AND NOT EXISTS (
            SELECT FROM pg_depend d WHERE d.classid = 'pg_language'::regclass
            AND d.objid = l.oid AND d.refclassid = 'pg_extension'::regclass AND d.deptype = 'e'
         )",
    )))
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(language))| (name, language))
        .collect())
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    if ddl.languages.iter().any(|(name, language)| {
        !valid_identifier(name) || !language.valid() || ddl.remove_languages.contains(name)
    }) || ddl
        .remove_languages
        .iter()
        .any(|name| !valid_identifier(name))
    {
        return Err(DbAdminError::Message(
            "Invalid or conflicting PostgreSQL language declarations",
        ));
    }
    Ok(())
}

pub(super) fn within(language: &Language, name: &str, schemas: &BTreeMap<String, Schema>) -> bool {
    schemas.values().any(|schema| {
        schema
            .objects
            .values()
            .any(|object| object.routine_language.as_deref() == Some(name))
    }) && handlers_within(language, schemas)
}

pub(super) fn handlers_within(language: &Language, schemas: &BTreeMap<String, Schema>) -> bool {
    language.functions().all(|(routine, arguments)| {
        routine.schema == "pg_catalog"
            || schemas.get(&routine.schema).is_some_and(|schema| {
                schema.objects.values().any(|object| {
                    object.kind == Kind::Function
                        && object.name == routine.name
                        && object.identity_arguments.as_deref() == Some(arguments)
                })
            })
    })
}

pub(super) fn plan<'a>(
    before: &Ddl,
    after: &'a Ddl,
    prune: bool,
    plan: &mut Plan,
) -> BTreeSet<(&'a str, &'a str, &'static str)> {
    for name in &after.remove_languages {
        if before.languages.contains_key(name) {
            plan.remove(
                prune,
                18,
                Subject::structural(Structural::Language, "pg_catalog", name),
                format!("DROP LANGUAGE {} RESTRICT", ident(name)),
            );
        }
    }
    let mut handlers = BTreeSet::new();
    for (name, desired) in &after.languages {
        let subject = Subject::structural(Structural::Language, "pg_catalog", name);
        let name = ident(name);
        let current = before.languages.get(subject.object);
        let owner_changed = desired.owner.as_ref().is_some_and(|owner| {
            current.and_then(|previous| previous.owner.as_ref()) != Some(owner)
        });
        let grants = desired.grants.as_ref().filter(|grants| {
            owner_changed || current.and_then(|previous| previous.grants.as_ref()) != Some(*grants)
        });
        // PostgreSQL keeps ACLs when replacing a language as untrusted, but
        // refuses GRANT and REVOKE on it. Stage its retained ACL before making
        // it untrusted, in the same transaction and ahead of dependent routines.
        let stage_trusted = !desired.trusted && grants.is_some();
        let install = current.is_none_or(|previous| {
            (desired.trusted || stage_trusted) != previous.trusted
                || !previous.same_functions(desired)
        });
        if install || stage_trusted {
            handlers.extend(desired.functions().map(|(routine, arguments)| {
                (routine.schema.as_str(), routine.name.as_str(), arguments)
            }));
        }
        if install {
            plan.push(
                INSTALL_ORDER,
                subject,
                if current.is_some() {
                    Action::Alter
                } else {
                    Action::Create
                },
                desired.install(&name, current.is_some(), desired.trusted || stage_trusted),
            );
        }
        if owner_changed && let Some(owner) = &desired.owner {
            plan.push(
                INSTALL_ORDER,
                subject,
                Action::Alter,
                format!("ALTER LANGUAGE {name} OWNER TO {}", ident(owner)),
            );
        }
        if let Some(grants) = grants
            && let Some(owner) = &desired.owner
        {
            let query = format!(
                "SELECT DISTINCT a.grantee FROM pg_language l
                 CROSS JOIN LATERAL aclexplode(coalesce(l.lanacl, acldefault('l', l.lanowner))) a
                 WHERE l.lanname::text = {}",
                literal(subject.object),
            );
            if let Some(sql) = acl::replace(grants, owner, &format!("LANGUAGE {name}"), &query) {
                plan.push(INSTALL_ORDER, subject, Action::Alter, sql);
            } else {
                plan.blockers
                    .push(format!("Invalid privileges for language {name}"));
            }
        }
        if stage_trusted {
            plan.push(
                INSTALL_ORDER,
                subject,
                Action::Alter,
                desired.install(&name, true, false),
            );
        }
        if current.and_then(|previous| previous.comment.as_ref()) != desired.comment.as_ref() {
            let comment = desired
                .comment
                .as_deref()
                .map_or_else(|| "NULL".into(), literal);
            plan.push(
                INSTALL_ORDER,
                subject,
                Action::Alter,
                format!("COMMENT ON LANGUAGE {name} IS {comment}"),
            );
        }
    }
    handlers
}
