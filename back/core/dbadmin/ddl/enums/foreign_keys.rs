use std::collections::BTreeSet;

use sqlx::PgConnection;
use uuid::Uuid;

use super::{DbAdminError, Ddl, Replacement, ident, literal, qualified};
use crate::core::dbadmin::ddl::Kind;

#[derive(sqlx::FromRow)]
pub(super) struct Dependency {
    oid: i64,
    schema: String,
    table: String,
    name: String,
    referenced_schema: String,
    referenced_table: String,
    definition: String,
    touches_rebuild: bool,
    unvalidated_rebuilt_branch: bool,
    #[sqlx(skip)]
    fingerprint: String,
    #[sqlx(skip)]
    shape: String,
    #[sqlx(skip)]
    members: Vec<Member>,
}

#[derive(sqlx::FromRow)]
struct Member {
    schema: String,
    table: String,
    referenced: String,
    name: String,
    comment: Option<String>,
    unsupported: bool,
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    replacements: &[Replacement<'_>],
    before: &Ddl,
    desired: &Ddl,
    prune: bool,
    rebuilt_partitions: &BTreeSet<i64>,
) -> Result<Vec<Dependency>, DbAdminError> {
    let keys: Vec<Dependency> = sqlx::query_as(include_str!("foreign_keys.sql"))
        .bind(replacements.iter().map(|ty| ty.schema).collect::<Vec<_>>())
        .bind(replacements.iter().map(|ty| ty.name).collect::<Vec<_>>())
        .bind(rebuilt_partitions.iter().copied().collect::<Vec<_>>())
        .fetch_all(&mut *connection)
        .await?;
    let mut preserved = Vec::new();
    for mut key in keys {
        if key.changed_in_ddl(before, desired, prune) {
            if key.touches_rebuild {
                return Err(DbAdminError::Plan(format!(
                    "Change foreign key {} separately from the ENUM partition rebuild",
                    key.name()
                )));
            }
            continue;
        }
        if key.unvalidated_rebuilt_branch {
            return Err(DbAdminError::Plan(format!(
                "Cannot preserve NOT VALID foreign key {} to a rebuilt partition branch",
                key.name()
            )));
        }
        key.capture(connection).await?;
        preserved.push(key);
    }
    Ok(preserved)
}

fn members(root: &str) -> String {
    format!(
        "WITH RECURSIVE member AS (
            SELECT c.* FROM pg_constraint c WHERE c.oid = ({root})
            UNION ALL
            SELECT c.* FROM pg_constraint c JOIN member p ON c.conparentid = p.oid
        )"
    )
}

fn fingerprint(root: &str) -> String {
    format!(
        "{} SELECT jsonb_agg(jsonb_build_array(to_jsonb(c), obj_description(c.oid, 'pg_constraint'),
            (SELECT jsonb_agg(jsonb_build_array(to_jsonb(t), obj_description(t.oid, 'pg_trigger'))
                    ORDER BY t.oid) FROM pg_trigger t WHERE t.tgconstraint = c.oid))
            ORDER BY c.oid)::text FROM member c",
        members(root)
    )
}

fn shape(root: &str) -> String {
    // A rebuilt partition has new relation and index OIDs, and dropped
    // columns can shift attribute numbers. Compare the logical bindings.
    format!(
        "{}{}",
        members(root),
        include_str!("foreign_keys_shape.sql")
    )
}

impl Dependency {
    fn changed_in_ddl(&self, before: &Ddl, desired: &Ddl, prune: bool) -> bool {
        let Some((key, original)) = before.schemas.get(&self.schema).and_then(|schema| {
            schema.objects.iter().find(|(_, object)| {
                object.kind == Kind::RefConstraint
                    && object.parent.as_deref() == Some(&self.table)
                    && object.name == self.name
            })
        }) else {
            return false;
        };
        // The regular plan drops changed or removed keys before ENUM
        // conversion and creates their declared replacements afterward.
        // A module may retain an equivalent key under its existing name.
        if let Some(target) = desired.schemas.get(&self.schema) {
            return target
                .objects
                .get(key)
                .map_or(prune, |wanted| !original.same_definition(wanted));
        }
        prune && desired.remove_schemas.contains(&self.schema)
    }

    fn name(&self) -> String {
        format!(
            "{}.{}",
            qualified(&self.schema, &self.table),
            ident(&self.name)
        )
    }

    pub(super) fn tables(&self) -> [String; 2] {
        [
            qualified(&self.schema, &self.table),
            qualified(&self.referenced_schema, &self.referenced_table),
        ]
    }

    fn root(&self) -> String {
        format!(
            "SELECT oid FROM pg_constraint WHERE conrelid = {}::regclass AND conname = {}
             AND contype = 'f' AND conparentid = 0",
            literal(&qualified(&self.schema, &self.table)),
            literal(&self.name)
        )
    }

    async fn capture(&mut self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        let root = "$1::bigint::oid";
        self.members = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{} SELECT n.nspname::text AS schema, r.relname::text AS table,
                format('%I.%I', rn.nspname, rr.relname) AS referenced, c.conname::text AS name,
                obj_description(c.oid, 'pg_constraint') AS comment,
                (EXISTS (SELECT FROM pg_trigger t WHERE t.tgconstraint = c.oid
                         AND (NOT t.tgisinternal OR t.tgenabled <> 'O'
                              OR t.tgname::text NOT IN ('RI_ConstraintTrigger_a_' || t.oid::text,
                                                       'RI_ConstraintTrigger_c_' || t.oid::text)
                              OR obj_description(t.oid, 'pg_trigger') IS NOT NULL))
                 OR EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_constraint'::regclass
                            AND d.objid = c.oid AND d.deptype = 'e')
                 -- A member is matched within this root's tree. Other foreign
                 -- keys between the same tables have separate trees.
                 OR count(*) OVER (PARTITION BY c.conrelid, c.confrelid) <> 1) AS unsupported
             FROM member c JOIN pg_class r ON r.oid = c.conrelid
             JOIN pg_namespace n ON n.oid = r.relnamespace
             JOIN pg_class rr ON rr.oid = c.confrelid
             JOIN pg_namespace rn ON rn.oid = rr.relnamespace
             ORDER BY c.oid",
            members(root)
        )))
        .bind(self.oid)
        .fetch_all(&mut *connection)
        .await?;
        if self.members.is_empty() || self.members.iter().any(|member| member.unsupported) {
            return Err(DbAdminError::Plan(format!(
                "Cannot recreate ENUM-dependent foreign key {} with unsupported metadata",
                self.name()
            )));
        }
        self.fingerprint = sqlx::query_scalar(sqlx::AssertSqlSafe(fingerprint(root)))
            .bind(self.oid)
            .fetch_one(&mut *connection)
            .await?;
        self.shape = sqlx::query_scalar(sqlx::AssertSqlSafe(shape(root)))
            .bind(self.oid)
            .fetch_one(connection)
            .await?;
        Ok(())
    }

    pub(super) fn detach(&self) -> String {
        let table = qualified(&self.schema, &self.table);
        let name = ident(&self.name);
        let fingerprint_sql = fingerprint(&self.root());
        let expected = literal(&self.fingerprint);
        let error = literal(&format!(
            "ENUM-dependent foreign key {} changed since inspection",
            self.name()
        ));
        format!(
            "DO {}",
            literal(&format!(
                "BEGIN
                    IF ({fingerprint_sql}) IS DISTINCT FROM {expected}
                       THEN RAISE EXCEPTION USING MESSAGE = {error}; END IF;
                    ALTER TABLE {table} DROP CONSTRAINT {name} RESTRICT;
                 END"
            ))
        )
    }

    pub(super) fn restore(&self) -> [String; 2] {
        let table = qualified(&self.schema, &self.table);
        let name = ident(&self.name);
        let definition = &self.definition;
        let root = self.root();
        let shape_sql = shape(&root);
        let expected = literal(&self.shape);
        let error = literal(&format!(
            "Could not preserve ENUM-dependent foreign key {}",
            self.name()
        ));
        let rename_prefix = Uuid::new_v4().simple();
        let archive = self
            .members
            .iter()
            .enumerate()
            .map(|(ordinal, member)| {
                let relation = literal(&qualified(&member.schema, &member.table));
                let reference = literal(&member.referenced);
                let name = literal(&member.name);
                let temporary = literal(&format!("dbadmin_fk_{rename_prefix}_{ordinal}"));
                let comment = member
                    .comment
                    .as_deref()
                    .map_or_else(|| "NULL".to_owned(), literal);
                format!("({relation}, {reference}, {name}, {temporary}, {comment}::text)")
            })
            .collect::<Vec<_>>()
            .join(", ");
        [
            format!("ALTER TABLE {table} ADD CONSTRAINT {name} {definition}"),
            format!(
                "DO {}",
                literal(&format!(
                    include_str!("foreign_keys_restore.sql"),
                    members_sql = members(&root),
                    shape_sql = shape_sql,
                    expected = expected,
                    error = error,
                    archive = archive,
                )),
            ),
        ]
    }
}
