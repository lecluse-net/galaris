use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    acl::{Grant, Privilege, role_sql},
    event::{Action, Structural, Subject},
    ident,
    plan::Plan,
};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Tables,
    Sequences,
    Routines,
    Types,
    Schemas,
}

impl Kind {
    fn sql(self) -> &'static str {
        match self {
            Self::Tables => "TABLES",
            Self::Sequences => "SEQUENCES",
            Self::Routines => "ROUTINES",
            Self::Types => "TYPES",
            Self::Schemas => "SCHEMAS",
        }
    }

    fn privileges(self) -> &'static [Privilege] {
        use Privilege::*;
        match self {
            Self::Tables => &[
                Select, Insert, Update, Delete, Truncate, References, Trigger, Maintain,
            ],
            Self::Sequences => &[Usage, Select, Update],
            Self::Routines => &[Execute],
            Self::Types => &[Usage],
            Self::Schemas => &[Usage, Create],
        }
    }

    fn baseline(self, role: &str, schema: Option<&str>) -> BTreeSet<Grant> {
        // Per-schema defaults only add grants. The database-level defaults
        // replace PostgreSQL's built-in privileges.
        if schema.is_some() {
            return BTreeSet::new();
        }
        let mut grants: BTreeSet<_> = self
            .privileges()
            .iter()
            .map(|&privilege| Grant {
                grantor: role.into(),
                grantee: Some(role.into()),
                grantable: false,
                privilege: Some(privilege),
            })
            .collect();
        let public_privilege = match self {
            Self::Routines => Some(Privilege::Execute),
            Self::Types => Some(Privilege::Usage),
            _ => None,
        };
        if let Some(privilege) = public_privilege {
            grants.insert(Grant {
                grantor: role.into(),
                grantee: None,
                grantable: false,
                privilege: Some(privilege),
            });
        }
        grants
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub role: String,
    pub kind: Kind,
    pub grants: BTreeSet<Grant>,
}

pub async fn inspect(
    connection: &mut PgConnection,
    schema: Option<&str>,
) -> Result<Vec<Rule>, DbAdminError> {
    let rows: Vec<Json<Rule>> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'role', pg_get_userbyid(d.defaclrole),
            'kind', CASE d.defaclobjtype
                WHEN 'r' THEN 'tables' WHEN 'S' THEN 'sequences' WHEN 'f' THEN 'routines'
                WHEN 'T' THEN 'types' WHEN 'n' THEN 'schemas' END,
            'grants', coalesce((
                SELECT jsonb_agg(jsonb_build_object(
                    'grantor', pg_get_userbyid(a.grantor),
                    'grantee', CASE WHEN a.grantee <> 0 THEN pg_get_userbyid(a.grantee) END,
                    'grantable', a.is_grantable, 'privilege', lower(a.privilege_type)
                )) FROM aclexplode(d.defaclacl) a
            ), '[]'::jsonb)
         ) FROM pg_default_acl d
         WHERE d.defaclnamespace = CASE WHEN $1::text IS NULL THEN 0::oid ELSE
             (SELECT oid FROM pg_namespace WHERE nspname = $1) END
         ORDER BY pg_get_userbyid(d.defaclrole)::text COLLATE \"C\", d.defaclobjtype",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows.into_iter().map(|Json(rule)| rule).collect())
}

fn by_role(rules: &[Rule]) -> BTreeMap<(&str, Kind), &BTreeSet<Grant>> {
    rules
        .iter()
        .map(|rule| ((rule.role.as_str(), rule.kind), &rule.grants))
        .collect()
}

pub fn plan(plan: &mut Plan, schema: Option<&str>, old: Option<&[Rule]>, new: Option<&[Rule]>) {
    let Some(new) = new else { return };
    let wanted = by_role(new);
    if wanted.len() != new.len()
        || new.iter().any(|rule| {
            schema.is_some() && rule.kind == Kind::Schemas
                || !super::acl::valid(&rule.grants, &rule.role)
                || rule.grants.iter().any(|grant| {
                    grant.grantor != rule.role
                        || grant
                            .privilege
                            .is_none_or(|privilege| !rule.kind.privileges().contains(&privilege))
                })
        })
    {
        plan.blockers
            .push("Invalid default privileges declaration".into());
        return;
    }
    let existing = by_role(old.unwrap_or_default());
    let roles_and_kinds: BTreeSet<_> = existing.keys().chain(wanted.keys()).copied().collect();
    let qualifier = schema
        .map(|schema| format!(" IN SCHEMA {}", ident(schema)))
        .unwrap_or_default();
    for (role, kind) in roles_and_kinds {
        let baseline = kind.baseline(role, schema);
        let current = existing.get(&(role, kind)).copied().unwrap_or(&baseline);
        let desired = wanted.get(&(role, kind)).copied().unwrap_or(&baseline);
        if current == desired {
            continue;
        }
        let prefix = format!(
            "ALTER DEFAULT PRIVILEGES FOR ROLE {}{qualifier}",
            ident(role)
        );
        let subject = Subject::structural(
            Structural::DefaultPrivileges,
            schema.unwrap_or("pg_catalog"),
            role,
        );
        let target = kind.sql();
        for grant in current.difference(desired) {
            let Some(privilege) = grant.privilege else {
                continue;
            };
            plan.push(
                98,
                subject,
                Action::Alter,
                format!(
                    "{prefix} REVOKE {} ON {target} FROM {}",
                    privilege.sql(),
                    role_sql(grant.grantee.as_deref())
                ),
            );
        }
        for grant in desired.difference(current) {
            let Some(privilege) = grant.privilege else {
                continue;
            };
            let option = if grant.grantable {
                " WITH GRANT OPTION"
            } else {
                ""
            };
            plan.push(
                98,
                subject,
                Action::Alter,
                format!(
                    "{prefix} GRANT {} ON {target} TO {}{option}",
                    privilege.sql(),
                    role_sql(grant.grantee.as_deref())
                ),
            );
        }
    }
}
