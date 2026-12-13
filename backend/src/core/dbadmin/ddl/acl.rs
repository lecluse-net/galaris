use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{ident, literal};

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Privilege {
    Usage,
    Create,
    Select,
    Insert,
    Update,
    Delete,
    Truncate,
    References,
    Trigger,
    Maintain,
    Execute,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub grantor: String,
    pub grantee: Option<String>,
    pub grantable: bool,
    // Older aggregate snapshots omit the privilege and imply EXECUTE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privilege: Option<Privilege>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub owner: String,
    pub comment: Option<String>,
    pub grants: BTreeSet<Grant>,
}

impl Access {
    pub fn valid_for(&self, privileges: &[Privilege]) -> bool {
        self.grants.iter().all(|grant| {
            grant
                .privilege
                .is_some_and(|privilege| privileges.contains(&privilege))
        }) && valid(&self.grants, &self.owner)
    }
}

pub(super) fn catalog_access(owner: &str, acl: &str, kind: char, comment: &str) -> String {
    let grants = catalog_grants(&format!("coalesce({acl}, acldefault('{kind}', {owner}))"));
    format!(
        "jsonb_build_object(
            'owner', pg_get_userbyid({owner}), 'comment', {comment},
            'grants', {grants}
         )"
    )
}

pub(super) fn catalog_grants(acl: &str) -> String {
    format!(
        "coalesce((
                SELECT jsonb_agg(jsonb_build_object(
                    'grantor', pg_get_userbyid(gr.grantor),
                    'grantee', CASE WHEN gr.grantee <> 0 THEN pg_get_userbyid(gr.grantee) END,
                    'grantable', gr.is_grantable, 'privilege', lower(gr.privilege_type)
                ))
                FROM aclexplode({acl}) gr
            ), '[]'::jsonb)"
    )
}

impl Privilege {
    pub fn sql(self) -> &'static str {
        match self {
            Self::Usage => "USAGE",
            Self::Create => "CREATE",
            Self::Select => "SELECT",
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
            Self::Truncate => "TRUNCATE",
            Self::References => "REFERENCES",
            Self::Trigger => "TRIGGER",
            Self::Maintain => "MAINTAIN",
            Self::Execute => "EXECUTE",
        }
    }
}

pub fn role_sql(role: Option<&str>) -> String {
    role.map(ident).unwrap_or_else(|| "PUBLIC".into())
}

pub fn valid(grants: &BTreeSet<Grant>, owner: &str) -> bool {
    valid_grants(grants, owner, None)
}

pub(super) fn valid_grants(
    grants: &BTreeSet<Grant>,
    owner: &str,
    table_grants: Option<&BTreeSet<Grant>>,
) -> bool {
    let mut pairs = BTreeSet::new();
    !owner.is_empty()
        && grants.iter().all(|grant| {
            !grant.grantor.is_empty()
                && grant.grantee.as_ref().is_none_or(|name| !name.is_empty())
                && (grant.grantee.is_some() || !grant.grantable)
                && pairs.insert((grant.privilege, &grant.grantor, &grant.grantee))
        })
        && in_grant_order(grants, owner, table_grants).is_some()
}

fn in_grant_order<'a>(
    grants: &'a BTreeSet<Grant>,
    owner: &str,
    table_grants: Option<&BTreeSet<Grant>>,
) -> Option<Vec<&'a Grant>> {
    // A grant option on the whole table authorizes a grant on any column.
    let mut grantors = table_grants
        .into_iter()
        .flatten()
        .filter_map(|grant| {
            grant
                .grantee
                .as_deref()
                .filter(|_| grant.grantable)
                .map(|grantee| (grant.privilege, grantee))
        })
        .collect::<BTreeSet<_>>();
    let mut remaining = grants.iter().collect::<Vec<_>>();
    let mut ordered = Vec::new();
    while !remaining.is_empty() {
        let before = remaining.len();
        remaining.retain(|grant| {
            if grant.grantor != owner
                && !grantors.contains(&(grant.privilege, grant.grantor.as_str()))
            {
                return true;
            }
            if grant.grantable
                && let Some(grantee) = &grant.grantee
            {
                grantors.insert((grant.privilege, grantee.as_str()));
            }
            ordered.push(*grant);
            false
        });
        if remaining.len() == before {
            return None;
        }
    }
    Some(ordered)
}

pub(super) fn grant_statements(
    grants: &BTreeSet<Grant>,
    owner: &str,
    target: &str,
    column: Option<(&str, &BTreeSet<Grant>)>,
) -> Option<String> {
    let mut statements = Vec::new();
    let columns = column.map_or_else(String::new, |(column, _)| format!(" ({})", ident(column)));
    for grant in in_grant_order(grants, owner, column.map(|(_, table_grants)| table_grants))? {
        let grantee = role_sql(grant.grantee.as_deref());
        let option = if grant.grantable {
            " WITH GRANT OPTION"
        } else {
            ""
        };
        let privilege = grant.privilege.unwrap_or(Privilege::Execute).sql();
        statements.push(format!(
            "PERFORM set_config('role', {}, true);
             EXECUTE {};",
            literal(&grant.grantor),
            literal(&format!(
                "GRANT {privilege}{columns} ON {target} TO {grantee}{option}"
            )),
        ));
    }
    Some(statements.join("\n"))
}

pub fn replace(
    grants: &BTreeSet<Grant>,
    owner: &str,
    target: &str,
    existing_grantees: &str,
) -> Option<String> {
    let statements = grant_statements(grants, owner, target, None)?;
    Some(reconcile(owner, target, existing_grantees, &statements))
}

pub(super) fn reconcile(
    owner: &str,
    target: &str,
    existing_grantees: &str,
    statements: &str,
) -> String {
    // Reset the effective grants as the destination owner, then replay each
    // delegation as its grantor. All privileges are finalized transactionally.
    format!("DO {}", literal(&format!(
        "DECLARE saved_role text := current_setting('role'); entry record; BEGIN
         PERFORM set_config('role', {}, true);
         FOR entry IN {existing_grantees}
         LOOP EXECUTE {} ||
             CASE WHEN entry.grantee = 0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(entry.grantee)) END ||
             ' CASCADE';
         END LOOP;
         {}
         PERFORM set_config('role', saved_role, true);
         END",
        literal(owner),
        literal(&format!("REVOKE ALL PRIVILEGES ON {target} FROM ")),
        statements,
    )))
}
