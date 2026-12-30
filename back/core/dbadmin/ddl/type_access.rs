use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{Kind, acl, ident, literal, qualified};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    acl: acl::Access,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    attribute_comments: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    constraint_comments: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    array_comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    multirange_comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    multirange_array_comment: Option<String>,
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, Access>, DbAdminError> {
    let access = acl::catalog_access(
        "t.typowner",
        "t.typacl",
        'T',
        "obj_description(t.oid, 'pg_type')",
    );
    let rows: Vec<(String, Json<Access>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.typname::text, jsonb_build_object(
            'acl', {access},
            'attribute_comments', coalesce((
                SELECT jsonb_object_agg(a.attname, d.description) FROM pg_attribute a
                JOIN pg_description d ON d.classoid = 'pg_class'::regclass
                    AND d.objoid = a.attrelid AND d.objsubid = a.attnum
                WHERE a.attrelid = t.typrelid AND a.attnum > 0 AND NOT a.attisdropped
            ), '{{}}'::jsonb),
            'constraint_comments', coalesce((
                SELECT jsonb_object_agg(c.conname, d.description) FROM pg_constraint c
                JOIN pg_description d ON d.classoid = 'pg_constraint'::regclass
                    AND d.objoid = c.oid AND d.objsubid = 0
                WHERE c.contypid = t.oid
            ), '{{}}'::jsonb),
            'array_comment', obj_description(t.typarray, 'pg_type'),
            'multirange_comment', obj_description(m.oid, 'pg_type'),
            'multirange_array_comment', obj_description(m.typarray, 'pg_type')
        )
        FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
        LEFT JOIN pg_range r ON r.rngtypid = t.oid
        LEFT JOIN pg_type m ON m.oid = r.rngmultitypid
        WHERE n.nspname = $1 AND (t.typtype IN ('d', 'r') OR (
            t.typtype = 'b' AND t.typisdefined AND t.oid >= 16384
            AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
                            AND d.objid = t.oid AND d.deptype = 'i')
        ) OR EXISTS (
            SELECT FROM pg_class c WHERE c.oid = t.typrelid AND c.relkind = 'c'
        ))
        AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
                        AND d.objid = t.oid AND d.deptype = 'e')",
    )))
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(access))| (name, access))
        .collect())
}

impl Access {
    pub(super) fn remove_attribute_comments(&mut self, names: &[String]) {
        for name in names {
            self.attribute_comments.remove(name);
        }
    }

    pub(super) fn project_domain_comments(&mut self, names: &BTreeMap<String, String>) {
        self.constraint_comments = std::mem::take(&mut self.constraint_comments)
            .into_iter()
            .filter_map(|(name, comment)| names.get(&name).map(|name| (name.clone(), comment)))
            .collect();
    }

    pub(super) fn comment(&self) -> Option<&str> {
        self.acl.comment.as_deref()
    }

    pub(super) fn valid(&self, kind: Kind) -> bool {
        matches!(kind, Kind::BaseType | Kind::Domain | Kind::CompositeType | Kind::RangeType)
            && self.acl.valid_for(&[acl::Privilege::Usage])
            && (self.attribute_comments.is_empty() || kind == Kind::CompositeType)
            && (self.constraint_comments.is_empty() || kind == Kind::Domain)
            && (kind == Kind::RangeType
                || (self.multirange_comment.is_none() && self.multirange_array_comment.is_none()))
            && self
                .attribute_comments
                .keys()
                .chain(self.constraint_comments.keys())
                .all(|name| !name.is_empty())
    }

    pub(super) fn statements(
        &self,
        schema: &str,
        name: &str,
        kind: Kind,
        previous: Option<&Self>,
    ) -> Result<Vec<(u8, String)>, DbAdminError> {
        if previous == Some(self) {
            return Ok(Vec::new());
        }
        let name = qualified(schema, name);
        let keyword = if kind == Kind::Domain {
            "DOMAIN"
        } else {
            "TYPE"
        };
        let target = format!("{keyword} {name}");
        let mut steps = Vec::new();
        if previous.and_then(|old| old.acl.comment.as_ref()) != self.acl.comment.as_ref() {
            steps.push((
                83,
                format!(
                    "COMMENT ON {target} IS {}",
                    comment_literal(self.acl.comment.as_ref()),
                ),
            ));
        }
        append_comments(
            &mut steps,
            &self.attribute_comments,
            previous.map(|old| &old.attribute_comments),
            |attribute| format!("COLUMN {name}.{}", ident(attribute)),
        );
        append_comments(
            &mut steps,
            &self.constraint_comments,
            previous.map(|old| &old.constraint_comments),
            |constraint| format!("CONSTRAINT {} ON DOMAIN {name}", ident(constraint)),
        );
        for (comment, old_comment, oid) in [
            (
                self.array_comment.as_ref(),
                previous.and_then(|old| old.array_comment.as_ref()),
                "t.typarray",
            ),
            (
                self.multirange_comment.as_ref(),
                previous.and_then(|old| old.multirange_comment.as_ref()),
                "m.oid",
            ),
            (
                self.multirange_array_comment.as_ref(),
                previous.and_then(|old| old.multirange_array_comment.as_ref()),
                "m.typarray",
            ),
        ] {
            if comment != old_comment {
                // PostgreSQL derives these types' ownership and privileges from their
                // parent. Resolve the name by its catalog link, including the schema.
                steps.push((83, format!("DO {}", literal(&format!(
                    "BEGIN EXECUTE (
                        SELECT format('COMMENT ON TYPE %I.%I IS %L', ns.nspname, generated.typname, {})
                        FROM pg_type t LEFT JOIN pg_range r ON r.rngtypid = t.oid
                        LEFT JOIN pg_type m ON m.oid = r.rngmultitypid
                        JOIN pg_type generated ON generated.oid = {oid}
                        JOIN pg_namespace ns ON ns.oid = generated.typnamespace
                        WHERE t.oid = {}::regtype
                    ); END",
                    comment_literal(comment),
                    literal(&name),
                )))));
            }
        }
        let owner_changed = previous.map(|old| &old.acl.owner) != Some(&self.acl.owner);
        if owner_changed {
            steps.push((
                100,
                format!("ALTER {target} OWNER TO {}", ident(&self.acl.owner)),
            ));
        }
        if owner_changed || previous.map(|old| &old.acl.grants) != Some(&self.acl.grants) {
            let statement = acl::replace(
                &self.acl.grants,
                &self.acl.owner,
                &target,
                &format!(
                    "SELECT DISTINCT a.grantee FROM pg_type t
                     CROSS JOIN LATERAL aclexplode(coalesce(t.typacl, acldefault('T', t.typowner))) a
                     WHERE t.oid = {}::regtype",
                    literal(&name),
                ),
            ).ok_or_else(|| DbAdminError::Plan(format!("Invalid USAGE grants for {target}")))?;
            steps.push((102, statement));
        }
        Ok(steps)
    }
}

fn append_comments(
    steps: &mut Vec<(u8, String)>,
    comments: &BTreeMap<String, String>,
    previous: Option<&BTreeMap<String, String>>,
    target: impl Fn(&str) -> String,
) {
    for name in comments
        .keys()
        .chain(previous.into_iter().flat_map(|comments| comments.keys()))
        .collect::<BTreeSet<_>>()
    {
        let comment = comments.get(name);
        if comment != previous.and_then(|comments| comments.get(name)) {
            steps.push((
                83,
                format!(
                    "COMMENT ON {} IS {}",
                    target(name),
                    comment_literal(comment)
                ),
            ));
        }
    }
}

fn comment_literal(comment: Option<&String>) -> String {
    comment.map_or_else(|| "NULL".into(), |text| literal(text))
}
