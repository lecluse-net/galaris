use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{Ddl, Schema, ident, literal, qualified, valid_schema};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Insert,
    Update,
    Delete,
    Truncate,
}

impl Operation {
    fn keyword(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Truncate => "truncate",
        }
    }

    fn all() -> BTreeSet<Self> {
        BTreeSet::from([Self::Insert, Self::Update, Self::Delete, Self::Truncate])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    pub schema: String,
    pub table: String,
    pub columns: Option<BTreeSet<String>>,
    pub row_filter: Option<String>,
}

impl Membership {
    fn sql(&self, drop: bool) -> String {
        // pg_publication_rel stores the individual tables of an ordinary
        // inheritance tree. ONLY replays those exact entries.
        let mut sql = format!("ONLY {}", qualified(&self.schema, &self.table));
        if !drop {
            if let Some(columns) = &self.columns {
                let columns = columns
                    .iter()
                    .map(|name| ident(name))
                    .collect::<Vec<_>>()
                    .join(", ");
                sql.push_str(&format!(" ({columns})"));
            }
            if let Some(filter) = &self.row_filter {
                sql.push_str(&format!(" WHERE ({filter})"));
            }
        }
        sql
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    #[serde(default)]
    pub all_tables: bool,
    #[serde(default)]
    pub schemas: BTreeSet<String>,
    #[serde(default)]
    pub tables: Vec<Membership>,
    #[serde(default = "Operation::all")]
    pub publish: BTreeSet<Operation>,
    #[serde(default)]
    pub via_partition_root: bool,
    pub owner: Option<String>,
    pub comment: Option<String>,
    #[serde(skip)]
    partitions: BTreeSet<(String, String)>,
}

impl Publication {
    fn members_by_table(&self) -> BTreeMap<(&str, &str), &Membership> {
        self.tables
            .iter()
            .map(|member| ((member.schema.as_str(), member.table.as_str()), member))
            .collect()
    }

    fn same_memberships(&self, other: &Self) -> bool {
        self.schemas == other.schemas && self.members_by_table() == other.members_by_table()
    }

    pub fn changes_to(&self, desired: &Self) -> bool {
        self.all_tables != desired.all_tables
            || !self.same_memberships(desired)
            || self.publish != desired.publish
            || self.via_partition_root != desired.via_partition_root
            || self.comment != desired.comment
            || desired
                .owner
                .as_ref()
                .is_some_and(|owner| self.owner.as_ref() != Some(owner))
    }

    pub fn within(&self, schemas: &BTreeMap<String, Schema>, whole_schemas: bool) -> bool {
        !self.all_tables
            && (!self.tables.is_empty() || !self.schemas.is_empty())
            && (self.schemas.is_empty() || whole_schemas)
            && self
                .schemas
                .iter()
                .all(|schema| schemas.contains_key(schema))
            && self.tables.iter().all(|member| {
                schemas
                    .get(&member.schema)
                    .is_some_and(|schema| schema.tables.contains_key(&member.table))
            })
            && self.partitions.iter().all(|(schema, table)| {
                schemas
                    .get(schema)
                    .is_some_and(|schema| schema.tables.contains_key(table))
            })
    }

    fn valid(&self) -> bool {
        let mut tables = BTreeSet::new();
        (!self.all_tables || self.schemas.is_empty() && self.tables.is_empty())
            && self.owner.as_ref().is_none_or(|owner| !owner.is_empty())
            && self.schemas.iter().all(|schema| valid_schema(schema))
            && self.tables.iter().all(|member| {
                valid_schema(&member.schema)
                    && !member.table.is_empty()
                    && member
                        .row_filter
                        .as_ref()
                        .is_none_or(|filter| !filter.trim().is_empty())
                    && member.columns.as_ref().is_none_or(|columns| {
                        self.schemas.is_empty()
                            && !columns.is_empty()
                            && columns.iter().all(|column| !column.is_empty())
                    })
                    && tables.insert((&member.schema, &member.table))
            })
    }

    fn memberships(&self, drop: bool) -> String {
        let mut entries = Vec::new();
        if !self.tables.is_empty() {
            let tables = self
                .tables
                .iter()
                .map(|table| table.sql(drop))
                .collect::<Vec<_>>()
                .join(", ");
            entries.push(format!("TABLE {tables}"));
        }
        if !self.schemas.is_empty() {
            let schemas = self
                .schemas
                .iter()
                .map(|schema| ident(schema))
                .collect::<Vec<_>>()
                .join(", ");
            entries.push(format!("TABLES IN SCHEMA {schemas}"));
        }
        entries.join(", ")
    }

    fn options(&self) -> String {
        let operations = self
            .publish
            .iter()
            .map(|op| op.keyword())
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "publish = {}, publish_via_partition_root = {}",
            literal(&operations),
            self.via_partition_root
        )
    }
}

pub fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    if ddl.publications.iter().any(|(name, publication)| {
        name.is_empty() || !publication.valid() || ddl.remove_publications.contains(name)
    }) || ddl.remove_publications.iter().any(String::is_empty)
    {
        return Err(DbAdminError::Message(
            "Invalid or conflicting publication declarations",
        ));
    }
    Ok(())
}

pub fn validate_restore(before: &Ddl, archived: &Ddl) -> Result<(), DbAdminError> {
    for (name, desired) in &archived.publications {
        if let Some(current) = before.publications.get(name) {
            if current.all_tables
                || !current.schemas.is_subset(&desired.schemas)
                || current.tables.iter().any(|entry| {
                    !desired
                        .tables
                        .iter()
                        .any(|member| member.schema == entry.schema && member.table == entry.table)
                })
            {
                return Err(DbAdminError::Plan(format!(
                    "Publication {} has memberships outside the backup",
                    ident(name)
                )));
            }
        }
    }
    Ok(())
}

pub async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, Publication>, DbAdminError> {
    let rows: Vec<(String, Json<Publication>, Json<BTreeSet<(String, String)>>)> = sqlx::query_as(
        "WITH RECURSIVE partitions(pub, relation) AS (
            (SELECT r.prpubid, c.oid FROM pg_publication_rel r
              JOIN pg_class c ON c.oid = r.prrelid WHERE c.relkind = 'p'
             UNION
             SELECT n.pnpubid, c.oid FROM pg_publication_namespace n
              JOIN pg_class c ON c.relnamespace = n.pnnspid WHERE c.relkind = 'p')
            UNION
            SELECT part.pub, i.inhrelid FROM partitions part JOIN pg_inherits i ON i.inhparent = part.relation
              JOIN pg_class c ON c.oid = i.inhrelid WHERE c.relispartition
         )
         SELECT p.pubname::text, jsonb_build_object(
            'all_tables', p.puballtables, 'via_partition_root', p.pubviaroot,
            'publish', array_remove(ARRAY[
              CASE WHEN p.pubinsert THEN 'insert' END, CASE WHEN p.pubupdate THEN 'update' END,
              CASE WHEN p.pubdelete THEN 'delete' END, CASE WHEN p.pubtruncate THEN 'truncate' END
            ], NULL),
            'owner', pg_get_userbyid(p.pubowner), 'comment', obj_description(p.oid, 'pg_publication'),
            'schemas', coalesce((
                SELECT jsonb_agg(n.nspname ORDER BY n.nspname COLLATE \"C\")
                FROM pg_publication_namespace pn JOIN pg_namespace n ON n.oid = pn.pnnspid
                WHERE pn.pnpubid = p.oid
            ), '[]'::jsonb),
            'tables', coalesce((
                SELECT jsonb_agg(jsonb_build_object(
                    'schema', n.nspname, 'table', c.relname, 'row_filter', pg_get_expr(r.prqual, r.prrelid),
                    'columns', CASE WHEN r.prattrs IS NOT NULL THEN ARRAY(
                        SELECT a.attname::text FROM pg_attribute a
                        WHERE a.attrelid = c.oid AND a.attnum = ANY(r.prattrs)
                        ORDER BY a.attname COLLATE \"C\"
                    ) END
                ) ORDER BY n.nspname COLLATE \"C\", c.relname COLLATE \"C\")
                FROM pg_publication_rel r JOIN pg_class c ON c.oid = r.prrelid
                JOIN pg_namespace n ON n.oid = c.relnamespace WHERE r.prpubid = p.oid
            ), '[]'::jsonb)
         ), coalesce((
              SELECT jsonb_agg(jsonb_build_array(n.nspname, c.relname))
              FROM partitions part JOIN pg_class c ON c.oid = part.relation
              JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE part.pub = p.oid AND c.relispartition
         ), '[]'::jsonb) FROM pg_publication p",
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(mut body), Json(partitions))| {
            body.partitions = partitions;
            (name, body)
        })
        .collect())
}

pub(super) fn plan(before: &Ddl, desired: &Ddl, prune: bool, plan: &mut super::plan::Plan) {
    use super::event::{Action, Structural, Subject};

    for (name, target) in &desired.publications {
        let subject = Subject::structural(Structural::Publication, "pg_catalog", name);
        let quoted = ident(name);
        let current = before.publications.get(name);
        let mut old = current;
        if old.is_some_and(|current| current.all_tables != target.all_tables) {
            if !prune {
                plan.blockers.push(format!(
                    "Changing FOR ALL TABLES requires --prune: {quoted}"
                ));
                continue;
            }
            plan.push(
                15,
                subject,
                Action::Drop,
                format!("DROP PUBLICATION {quoted}"),
            );
            old = None;
        }
        let members = target.memberships(false);
        if let Some(old) = old {
            if !old.same_memberships(target) {
                if members.is_empty() {
                    // The former members may themselves be dropped in this plan.
                    plan.push(
                        14,
                        subject,
                        Action::Alter,
                        format!("ALTER PUBLICATION {quoted} DROP {}", old.memberships(true)),
                    );
                } else {
                    plan.push(
                        82,
                        subject,
                        Action::Alter,
                        format!("ALTER PUBLICATION {quoted} SET {members}"),
                    );
                }
            }
            if old.publish != target.publish || old.via_partition_root != target.via_partition_root
            {
                plan.push(
                    83,
                    subject,
                    Action::Alter,
                    format!("ALTER PUBLICATION {quoted} SET ({})", target.options()),
                );
            }
        } else {
            let scope = if target.all_tables {
                " FOR ALL TABLES".to_owned()
            } else if members.is_empty() {
                String::new()
            } else {
                format!(" FOR {members}")
            };
            plan.push(
                82,
                subject,
                Action::Create,
                format!(
                    "CREATE PUBLICATION {quoted}{scope} WITH ({})",
                    target.options()
                ),
            );
        }
        if old.and_then(|previous| previous.comment.as_ref()) != target.comment.as_ref() {
            let comment = target
                .comment
                .as_deref()
                .map(literal)
                .unwrap_or_else(|| "NULL".into());
            plan.push(
                84,
                subject,
                Action::Alter,
                format!("COMMENT ON PUBLICATION {quoted} IS {comment}"),
            );
        }
        let owner = target
            .owner
            .as_ref()
            .or_else(|| current.and_then(|previous| previous.owner.as_ref()));
        if let Some(owner) = owner
            && old.and_then(|previous| previous.owner.as_ref()) != Some(owner)
        {
            plan.push(
                86,
                subject,
                Action::Alter,
                format!("ALTER PUBLICATION {quoted} OWNER TO {}", ident(owner)),
            );
        }
    }
    for name in &desired.remove_publications {
        if before.publications.contains_key(name) {
            let subject = Subject::structural(Structural::Publication, "pg_catalog", name);
            plan.remove(
                prune,
                15,
                subject,
                format!("DROP PUBLICATION {}", ident(name)),
            );
        }
    }
}
