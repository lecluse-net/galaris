use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgConnection;

use super::super::literal;
use super::{DbAdminError, TriggerMode, ident, qualified};

#[derive(sqlx::FromRow, PartialEq, Eq)]
struct Root {
    oid: i64,
    relation: i64,
    kind: String,
    row: bool,
    mode: String,
    comment: Option<String>,
}

#[derive(sqlx::FromRow, PartialEq, Eq)]
struct Partition {
    relation: i64,
    parent: i64,
    schema: String,
    table: String,
    detach_pending: bool,
}

#[derive(sqlx::FromRow, PartialEq, Eq)]
struct CloneIdentity {
    oid: i64,
    parent: i64,
    relation: i64,
    schema: String,
    table: String,
    name: String,
    comment: Option<String>,
}

#[derive(sqlx::FromRow, PartialEq, Eq)]
struct CloneTrigger {
    #[sqlx(flatten)]
    identity: CloneIdentity,
    mode: String,
}

pub(in super::super::super::super) struct Replacement<'a> {
    schema: &'a str,
    table: &'a str,
    name: &'a str,
    root: Root,
    row: bool,
    transition: Transition,
    mode: TriggerMode,
    partitions: Vec<Partition>,
    clones: Vec<CloneTrigger>,
}

#[derive(Debug)]
pub(in super::super::super::super) struct ReplacementTarget {
    pub name: String,
    pub relation: String,
    pub row: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super::super::super) enum Transition {
    Keep,
    CreateClones,
    RemoveClones,
}

impl Transition {
    pub(in super::super::super::super) fn between(previous_row: bool, target_row: bool) -> Self {
        match (previous_row, target_row) {
            (false, true) => Self::CreateClones,
            (true, false) => Self::RemoveClones,
            _ => Self::Keep,
        }
    }
}

#[derive(Debug)]
pub(in super::super::super::super) struct ReplacementOptions {
    pub target: ReplacementTarget,
    pub mode: TriggerMode,
    pub transition: Transition,
    pub partitions: BTreeSet<(String, String)>,
}

impl<'a> Replacement<'a> {
    pub(in super::super::super::super) async fn prepare(
        connection: &mut PgConnection,
        schema: &'a str,
        table: &'a str,
        name: &'a str,
        options: &ReplacementOptions,
        scope: &BTreeSet<(String, String)>,
        accepts_clone: impl Fn(&str, &str, &str) -> bool,
    ) -> Result<Self, DbAdminError> {
        let target = &options.target;
        let Some(root) = current(connection, schema, table, name).await? else {
            return Err(changed(schema, table, name));
        };
        let matches_relation: bool = sqlx::query_scalar(
            "SELECT coalesce(pg_catalog.to_regclass($1)::oid = $2::bigint::oid, false)",
        )
        .bind(&target.relation)
        .bind(root.relation)
        .fetch_one(&mut *connection)
        .await?;
        if target.name != name || !matches_relation {
            return Err(DbAdminError::Plan(format!(
                "The SQL definition does not match the declared trigger {}",
                identity(schema, table, name),
            )));
        }
        let mut replacement = Self {
            schema,
            table,
            name,
            root,
            row: target.row,
            transition: options.transition,
            mode: options.mode,
            partitions: Vec::new(),
            clones: Vec::new(),
        };
        let actual_transition = if replacement.root.kind == "p" {
            Transition::between(replacement.root.row, target.row)
        } else {
            Transition::Keep
        };
        if actual_transition != options.transition {
            return Err(replacement.migration(
                "switching between row and statement trigger granularity requires the complete partition tree in the DDL scope",
            ));
        }
        let partitions = if replacement.root.kind == "p" {
            if replacement.root.row || target.row {
                let partitions = replacement.partitions(connection).await?;
                replacement.check_scope(&partitions, scope, accepts_clone)?;
                Some(partitions)
            } else {
                None
            }
        } else {
            None
        };

        // PostgreSQL uses SHARE ROW EXCLUSIVE for CREATE TRIGGER. Lock the
        // whole tree for row triggers, including foreign partitions.
        // A statement trigger needs only its own relation. Views and
        // standalone foreign tables acquire their lock in CREATE TRIGGER.
        if matches!(replacement.root.kind.as_str(), "p" | "r") {
            let only = if partitions.is_some() { "" } else { "ONLY " };
            let relation = qualified(schema, table);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE {only}{relation} IN SHARE ROW EXCLUSIVE MODE"
            )))
            .execute(&mut *connection)
            .await?;
            if current(connection, schema, table, name).await?.as_ref() != Some(&replacement.root) {
                return Err(changed(schema, table, name));
            }
        }
        if replacement.root.kind == "p" {
            replacement.clones = clones(connection, replacement.root.oid).await?;
            if let Some(partitions) = partitions {
                // A concurrent attachment can race with the first inspection.
                // Recheck the locked tree before altering any trigger.
                if replacement.partitions(connection).await? != partitions {
                    return Err(changed(schema, table, name));
                }
                replacement.partitions = partitions;
                if options.transition != Transition::Keep {
                    let locked = replacement.partitions.iter()
                        .filter(|partition| partition.relation != replacement.root.relation)
                        .map(|partition| (partition.schema.clone(), partition.table.clone()))
                        .collect::<BTreeSet<_>>();
                    if locked != options.partitions {
                        return Err(replacement.migration("the live partition tree differs from the DDL"));
                    }
                }
            }
            if replacement.root.row
                && !replacement.matches_tree(replacement.root.oid, &replacement.clones)
            {
                return Err(replacement
                    .migration("the row trigger's clones do not match the partition tree"));
            }
            if !replacement.root.row && !replacement.clones.is_empty() {
                return Err(
                    replacement.migration("the statement trigger still has partition clones")
                );
            }
            match options.transition {
                Transition::CreateClones => replacement.check_clone_collisions(connection).await?,
                Transition::RemoveClones => replacement.check_dependencies(connection).await?,
                Transition::Keep => {}
            }
        }
        Ok(replacement)
    }

    pub(in super::super::super::super) async fn finish(
        &self,
        connection: &mut PgConnection,
    ) -> Result<(), DbAdminError> {
        let Some(root) = current(connection, self.schema, self.table, self.name).await? else {
            return Err(changed(self.schema, self.table, self.name));
        };
        let keeps_oid = self.transition != Transition::RemoveClones;
        if (root.oid == self.root.oid) != keeps_oid
            || root.relation != self.root.relation
            || root.kind != self.root.kind
            || self.row != root.row
            || keeps_oid && root.comment != self.root.comment
        {
            return Err(changed(self.schema, self.table, self.name));
        }
        if self.root.kind != "p" {
            return Ok(());
        }
        let current = clones(connection, root.oid).await?;
        match self.transition {
            Transition::CreateClones => {
                if !self.matches_tree(root.oid, &current) {
                    return Err(changed(self.schema, self.table, self.name));
                }
                for clone in &current {
                    restore_mode(connection, clone, self.mode).await?;
                }
                self.restore_root(connection, &root).await?;
                let restored = clones(connection, root.oid).await?;
                if current.len() != restored.len() || current.iter().zip(restored)
                    .any(|(before, after)| before.identity != after.identity || after.mode != self.mode.code())
                {
                    return Err(changed(self.schema, self.table, self.name));
                }
                return Ok(());
            }
            Transition::RemoveClones => {
                if !current.is_empty() {
                    return Err(changed(self.schema, self.table, self.name));
                }
                if let Some(comment) = &self.root.comment {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "COMMENT ON TRIGGER {} ON {} IS {}",
                        ident(self.name), qualified(self.schema, self.table), literal(comment),
                    )))
                    .execute(&mut *connection)
                    .await?;
                }
                self.restore_root(connection, &root).await?;
                return Ok(());
            }
            Transition::Keep => {}
        }
        if self.clones.len() != current.len()
            || self
                .clones
                .iter()
                .zip(&current)
                .any(|(before, after)| before.identity != after.identity)
        {
            return Err(changed(self.schema, self.table, self.name));
        }
        for (before, after) in self.clones.iter().zip(&current) {
            if before.mode != after.mode {
                restore_mode(connection, after, TriggerMode::from_code(&before.mode)?).await?;
            }
        }
        if self.clones != current && clones(connection, root.oid).await? != self.clones {
            return Err(changed(self.schema, self.table, self.name));
        }
        Ok(())
    }

    fn matches_tree(&self, root: i64, clones: &[CloneTrigger]) -> bool {
        if self.partitions.len() != clones.len() + 1 {
            return false;
        }
        let mut triggers = BTreeMap::from([(self.root.relation, (root, 0))]);
        for clone in clones {
            if clone.identity.name != self.name
                || triggers.insert(clone.identity.relation, (clone.identity.oid, clone.identity.parent)).is_some()
            {
                return false;
            }
        }
        self.partitions.iter().filter(|partition| partition.parent != 0).all(|partition| {
            triggers.get(&partition.relation).zip(triggers.get(&partition.parent))
                .is_some_and(|((_, recorded_parent), (parent, _))| recorded_parent == parent)
        })
    }

    async fn restore_root(&self, connection: &mut PgConnection, root: &Root) -> Result<(), DbAdminError> {
        if root.mode != self.mode.code() {
            set_mode(connection, self.schema, self.table, self.name, self.mode).await?;
        }
        if !current(connection, self.schema, self.table, self.name).await?.is_some_and(|actual| {
            actual.oid == root.oid && actual.relation == root.relation && actual.row == root.row
                && actual.mode == self.mode.code() && actual.comment == self.root.comment
        }) {
            return Err(changed(self.schema, self.table, self.name));
        }
        Ok(())
    }

    async fn check_clone_collisions(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        let relations = self.partitions.iter().filter(|partition| partition.parent != 0)
            .map(|partition| partition.relation).collect::<Vec<_>>();
        let existing: Option<(String, String)> = sqlx::query_as(
            "SELECT n.nspname::text, c.relname::text FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE t.tgrelid::bigint = ANY($1) AND t.tgname = $2 ORDER BY 1, 2 LIMIT 1",
        )
        .bind(relations)
        .bind(self.name)
        .fetch_optional(connection)
        .await?;
        if let Some((schema, table)) = existing {
            return Err(DbAdminError::Plan(format!(
                "Cannot create a partition trigger clone because {} already exists",
                identity(&schema, &table, self.name),
            )));
        }
        Ok(())
    }

    async fn check_dependencies(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        let triggers = std::iter::once(self.root.oid)
            .chain(self.clones.iter().map(|clone| clone.identity.oid)).collect::<Vec<_>>();
        let extension: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_depend WHERE
               classid = 'pg_catalog.pg_trigger'::regclass
               AND objid::bigint = ANY($1) AND deptype IN ('e', 'x'))",
        )
        .bind(triggers)
        .fetch_one(connection)
        .await?;
        if extension {
            return Err(self.migration("a trigger or clone has an extension dependency"));
        }
        Ok(())
    }

    fn check_scope(
        &self,
        partitions: &[Partition],
        scope: &BTreeSet<(String, String)>,
        accepts_clone: impl Fn(&str, &str, &str) -> bool,
    ) -> Result<(), DbAdminError> {
        for partition in partitions {
            let relation = qualified(&partition.schema, &partition.table);
            if partition.detach_pending {
                return Err(self.migration(&format!("partition {relation} is being detached")));
            }
            if !scope.contains(&(partition.schema.clone(), partition.table.clone())) {
                return Err(self.migration(&format!(
                    "partition relation {relation} is outside the DDL scope"
                )));
            }
            if partition.relation != self.root.relation
                && !accepts_clone(&partition.schema, &partition.table, self.name)
            {
                return Err(self.migration(&format!(
                    "trigger clone on {relation} is outside the DDL trigger scope"
                )));
            }
        }
        Ok(())
    }

    async fn partitions(
        &self,
        connection: &mut PgConnection,
    ) -> Result<Vec<Partition>, DbAdminError> {
        Ok(sqlx::query_as(
            "WITH RECURSIVE tree AS (
                SELECT $1::bigint::oid AS oid, 0::oid AS parent, false AS detach_pending
                UNION ALL
                SELECT i.inhrelid, i.inhparent, i.inhdetachpending FROM tree
                JOIN pg_catalog.pg_inherits i ON i.inhparent = tree.oid
            )
            SELECT c.oid::bigint AS relation, tree.parent::bigint, n.nspname::text AS schema,
                   c.relname::text AS table, tree.detach_pending
            FROM tree JOIN pg_catalog.pg_class c ON c.oid = tree.oid
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            ORDER BY c.oid",
        )
        .bind(self.root.relation)
        .fetch_all(connection)
        .await?)
    }

    fn migration(&self, reason: &str) -> DbAdminError {
        DbAdminError::Plan(format!(
            "Changing trigger {} on a partitioned table requires an explicit migration: {reason}",
            identity(self.schema, self.table, self.name)
        ))
    }
}

async fn restore_mode(
    connection: &mut PgConnection,
    clone: &CloneTrigger,
    mode: TriggerMode,
) -> Result<(), DbAdminError> {
    if clone.mode != mode.code() {
        set_mode(
            connection,
            &clone.identity.schema,
            &clone.identity.table,
            &clone.identity.name,
            mode,
        )
        .await?;
    }
    Ok(())
}

async fn set_mode(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    name: &str,
    mode: TriggerMode,
) -> Result<(), DbAdminError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE ONLY {} {} TRIGGER {}",
        qualified(schema, table),
        mode.action(),
        ident(name),
    )))
    .execute(connection)
    .await?;
    Ok(())
}

async fn clones(connection: &mut PgConnection, root: i64) -> Result<Vec<CloneTrigger>, DbAdminError> {
    Ok(sqlx::query_as(
            "WITH RECURSIVE tree AS (
                SELECT t.* FROM pg_catalog.pg_trigger t WHERE t.tgparentid = $1::bigint::oid
                UNION ALL
                SELECT t.* FROM pg_catalog.pg_trigger t JOIN tree ON t.tgparentid = tree.oid
            )
            SELECT t.oid::bigint, t.tgparentid::bigint AS parent, t.tgrelid::bigint AS relation,
                   n.nspname::text AS schema, c.relname::text AS table, t.tgname::text AS name,
                   t.tgenabled::text AS mode, obj_description(t.oid, 'pg_trigger') AS comment
            FROM tree t JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace ORDER BY t.oid",
        )
        .bind(root)
        .fetch_all(connection)
        .await?)
}

async fn current(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    name: &str,
) -> Result<Option<Root>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT t.oid::bigint, c.oid::bigint AS relation, c.relkind::text AS kind,
                (t.tgtype & 1) <> 0 AS row, t.tgenabled::text AS mode,
                obj_description(t.oid, 'pg_trigger') AS comment
         FROM pg_catalog.pg_trigger t
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relname = $2 AND t.tgname = $3
           AND NOT t.tgisinternal AND t.tgparentid = 0 AND t.tgconstraint = 0",
    )
    .bind(schema)
    .bind(table)
    .bind(name)
    .fetch_optional(connection)
    .await?)
}

fn identity(schema: &str, table: &str, name: &str) -> String {
    format!("{}.{}", qualified(schema, table), ident(name))
}

fn changed(schema: &str, table: &str, name: &str) -> DbAdminError {
    DbAdminError::Plan(format!(
        "Trigger {} changed while the operation was running",
        identity(schema, table, name),
    ))
}
