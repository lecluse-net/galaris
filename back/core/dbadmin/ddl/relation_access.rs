use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Kind, Object, Table,
    acl::{self, Grant, Privilege},
    ident, literal, qualified,
};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Relation {
    Table,
    ForeignTable,
    View,
    MaterializedView,
    Sequence,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Access {
    pub relation: Relation,
    owner: String,
    grants: BTreeSet<Grant>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    columns: BTreeMap<String, BTreeSet<Grant>>,
}

pub(super) fn declared<'a>(
    tables: &'a BTreeMap<String, Table>,
    objects: &'a BTreeMap<String, Object>,
) -> BTreeMap<&'a str, Relation> {
    tables
        .iter()
        .map(|(name, table)| {
            let relation = if table.foreign.is_some() {
                Relation::ForeignTable
            } else {
                Relation::Table
            };
            (name.as_str(), relation)
        })
        .chain(objects.values().filter_map(|object| {
            let relation = match object.kind {
                Kind::View => Relation::View,
                Kind::MaterializedView => Relation::MaterializedView,
                Kind::Sequence => Relation::Sequence,
                _ => return None,
            };
            Some((object.name.as_str(), relation))
        }))
        .chain(
            tables
                .values()
                .flat_map(|table| &table.columns)
                .filter_map(|column| column.identity_sequence.as_ref())
                .map(|sequence| (sequence.name.as_str(), Relation::Sequence)),
        )
        .collect()
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
    declared: &BTreeMap<&str, Relation>,
) -> Result<BTreeMap<String, Access>, DbAdminError> {
    let names = declared.keys().copied().collect::<Vec<_>>();
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let grants = acl::catalog_grants(
        "coalesce(c.relacl, acldefault(CASE WHEN c.relkind = 'S' THEN 's' ELSE 'r' END::\"char\", c.relowner))",
    );
    let column_grants = acl::catalog_grants("a.attacl");
    let rows = sqlx::query_as::<_, (String, Json<Access>)>(sqlx::AssertSqlSafe(format!(
        "SELECT c.relname::text, jsonb_build_object(
            'relation', CASE c.relkind WHEN 'v' THEN 'view' WHEN 'm' THEN 'materialized-view'
                        WHEN 'S' THEN 'sequence' WHEN 'f' THEN 'foreign-table' ELSE 'table' END,
            'owner', pg_get_userbyid(c.relowner),
            'grants', {grants},
            'columns', coalesce((
                SELECT jsonb_object_agg(a.attname, {column_grants})
                FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0
                    AND NOT a.attisdropped AND cardinality(a.attacl) > 0
            ), '{{}}'::jsonb)
         )
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relname::text = ANY($2) AND c.relkind IN ('r', 'p', 'f', 'v', 'm', 'S')"
    )))
    .bind(schema)
    .bind(&names)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(access))| (name, access))
        .collect())
}

impl Access {
    pub(super) fn owner(&self) -> &str {
        &self.owner
    }

    pub(super) fn statements(
        &self,
        schema: &str,
        name: &str,
        previous: Option<&Self>,
    ) -> Result<Vec<(u8, String)>, DbAdminError> {
        use Privilege::{
            Delete, Insert, Maintain, References, Select, Trigger, Truncate, Update, Usage,
        };
        let sequence = self.relation == Relation::Sequence;
        let (kind, usage, owner_order, allowed) = match self.relation {
            Relation::Sequence => ("SEQUENCE", 's', 101, &[Select, Update, Usage][..]),
            relation => {
                let kind = match relation {
                    Relation::Table => "TABLE",
                    Relation::ForeignTable => "FOREIGN TABLE",
                    Relation::View => "VIEW",
                    Relation::MaterializedView => "MATERIALIZED VIEW",
                    Relation::Sequence => unreachable!(),
                };
                (
                    kind,
                    'r',
                    100,
                    &[
                        Select, Insert, Update, Delete, Truncate, References, Trigger, Maintain,
                    ][..],
                )
            }
        };
        let relation = qualified(schema, name);
        let invalid = || DbAdminError::Plan(format!("Invalid privileges for {kind} {relation}"));
        let permitted = |grants: &BTreeSet<Grant>, allowed: &[Privilege]| {
            grants.iter().all(|grant| {
                grant
                    .privilege
                    .is_some_and(|privilege| allowed.contains(&privilege))
            })
        };
        if !permitted(&self.grants, allowed)
            || !acl::valid(&self.grants, &self.owner)
            || sequence && !self.columns.is_empty()
            || self.columns.iter().any(|(name, grants)| {
                name.is_empty()
                    || !permitted(grants, &[Select, Insert, Update, References])
                    || !acl::valid_grants(grants, &self.owner, Some(&self.grants))
            })
        {
            return Err(invalid());
        }

        let mut steps = Vec::new();
        let owner_changed = previous.is_none_or(|old| old.owner != self.owner);
        if owner_changed {
            steps.push((
                owner_order,
                format!("ALTER {kind} {relation} OWNER TO {}", ident(&self.owner)),
            ));
        }
        let relation_changed =
            owner_changed || previous.is_none_or(|old| old.grants != self.grants);
        let target = format!("{} {relation}", if sequence { "SEQUENCE" } else { "TABLE" });
        let catalog_relation = format!("{}::regclass", literal(&relation));
        let has_columns =
            !self.columns.is_empty() || previous.is_some_and(|old| !old.columns.is_empty());
        let reset_columns = has_columns
            && (relation_changed || previous.is_some_and(|old| old.columns != self.columns));
        if relation_changed || reset_columns {
            let existing = format!(
                "SELECT DISTINCT a.grantee FROM pg_class c CROSS JOIN LATERAL
                 aclexplode(coalesce(c.relacl, acldefault('{usage}', c.relowner))) a
                 WHERE c.oid = {catalog_relation}"
            );
            let table_grants = acl::grant_statements(&self.grants, &self.owner, &target, None)
                .ok_or_else(invalid)?;
            let statements = if reset_columns {
                let column_grants = self
                    .columns
                    .iter()
                    .map(|(column, grants)| {
                        acl::grant_statements(
                            grants,
                            &self.owner,
                            &target,
                            Some((column, &self.grants)),
                        )
                        .ok_or_else(invalid)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                // Revoking a grant option on TABLE does not reliably cascade to
                // column ACLs. Once the table ACL is reset, add a temporary
                // column grant option for each remaining grantor. Revoking
                // these options as owner lets PostgreSQL cascade the column
                // grants, even if a previous table grant was already revoked.
                format!(
                    "FOR entry IN SELECT DISTINCT a.attname, x.grantor, x.privilege_type FROM pg_attribute a
                         CROSS JOIN LATERAL aclexplode(a.attacl) x
                         WHERE a.attrelid = {catalog_relation} AND a.attnum > 0 AND NOT a.attisdropped
                           AND x.grantor <> (SELECT relowner FROM pg_class WHERE oid = {catalog_relation})
                     LOOP EXECUTE 'GRANT ' || entry.privilege_type || ' (' || quote_ident(entry.attname) || {} ||
                         quote_ident(pg_get_userbyid(entry.grantor)) || ' WITH GRANT OPTION';
                     END LOOP;
                     FOR entry IN SELECT DISTINCT a.attname, x.grantee FROM pg_attribute a
                         CROSS JOIN LATERAL aclexplode(a.attacl) x
                         WHERE a.attrelid = {catalog_relation} AND a.attnum > 0 AND NOT a.attisdropped
                     LOOP EXECUTE 'REVOKE ALL PRIVILEGES (' || quote_ident(entry.attname) || {} ||
                         CASE WHEN entry.grantee = 0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(entry.grantee)) END ||
                         ' CASCADE';
                     END LOOP;
                     {table_grants}
                     {}",
                    literal(&format!(") ON {target} TO ")),
                    literal(&format!(") ON {target} FROM ")),
                    column_grants.join("\n"),
                )
            } else {
                table_grants
            };
            let sql = acl::reconcile(&self.owner, &target, &existing, &statements);
            steps.push((102, sql));
        }
        Ok(steps)
    }
}
