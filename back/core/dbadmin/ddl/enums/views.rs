use std::collections::{BTreeMap, BTreeSet};

use sqlx::{Connection, PgConnection};

use super::{DbAdminError, Replacement, array_literal, array_mapping, ident, literal, qualified};
use crate::core::dbadmin::ddl::relation_access::{self, Relation};

const VIEW_FINGERPRINT: &str = include_str!("view_fingerprint.sql");

#[derive(sqlx::FromRow)]
pub(super) struct Dependency {
    oid: i64,
    schema: String,
    name: String,
    owner: String,
    definition: String,
    fingerprint: String,
    options: Vec<String>,
    option_sql: Option<String>,
    placeholder_columns: String,
    unsupported: bool,
    rebuild: bool,
    materialized: bool,
    refresh: bool,
    access_method: Option<String>,
    tablespace: Option<String>,
    prerequisites: Vec<i64>,
    #[sqlx(skip)]
    metadata: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct ViewDefault {
    column: String,
    expression: String,
    type_name: String,
    enum_schema: Option<String>,
    enum_name: Option<String>,
    is_array: bool,
    label: Option<String>,
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    replacements: &[Replacement<'_>],
) -> Result<Vec<Dependency>, DbAdminError> {
    // The catalog graph has high planner estimates even on a small database.
    // Keep JIT compilation out of this read without changing the enclosing plan.
    let mut catalog = connection.begin().await?;
    sqlx::query("SET LOCAL jit = off")
        .execute(&mut *catalog)
        .await?;
    let mut pending: Vec<Dependency> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        include_str!("views_scope.sql"),
        fingerprint = VIEW_FINGERPRINT,
    )))
    .bind(replacements.iter().map(|ty| ty.schema).collect::<Vec<_>>())
    .bind(replacements.iter().map(|ty| ty.name).collect::<Vec<_>>())
    .fetch_all(&mut *catalog)
    .await?;
    catalog.rollback().await?;
    for view in &mut pending {
        if view.unsupported {
            return Err(DbAdminError::Plan(format!(
                "Unsupported ENUM dependency on view {}",
                qualified(&view.schema, &view.name)
            )));
        }
        if view.rebuild {
            if view.refresh
                && sqlx::query_scalar(sqlx::AssertSqlSafe(foreign_dependencies("$1::bigint")))
                    .bind(view.oid)
                    .fetch_one(&mut *connection)
                    .await?
            {
                return Err(DbAdminError::Plan(view.foreign_dependency_error()));
            }
            view.capture_metadata(connection, replacements).await?;
        }
    }

    // Restore sources before their dependents, including through views
    // that did not have to change during the migration.
    let mut ordered = Vec::with_capacity(pending.len());
    let mut restored = BTreeSet::new();
    while !pending.is_empty() {
        let Some(index) = pending
            .iter()
            .position(|view| view.prerequisites.iter().all(|oid| restored.contains(oid)))
        else {
            return Err(DbAdminError::Message("Cannot order ENUM view dependencies"));
        };
        let view = pending.remove(index);
        restored.insert(view.oid);
        ordered.push(view);
    }
    Ok(ordered)
}

impl Dependency {
    fn kind(&self) -> &'static str {
        if self.materialized {
            "MATERIALIZED VIEW"
        } else {
            "VIEW"
        }
    }

    fn foreign_dependency_error(&self) -> String {
        format!(
            "Cannot refresh ENUM-dependent materialized view {} because it depends on a foreign table",
            qualified(&self.schema, &self.name)
        )
    }

    async fn capture_metadata(
        &mut self,
        connection: &mut PgConnection,
        replacements: &[Replacement<'_>],
    ) -> Result<(), DbAdminError> {
        let view = qualified(&self.schema, &self.name);
        let unsupported: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_trigger WHERE tgrelid::bigint = $1 AND tgenabled <> 'O'
                 UNION ALL SELECT FROM pg_rewrite WHERE ev_class::bigint = $1 AND ev_enabled <> 'O'
                 UNION ALL SELECT FROM pg_attribute a WHERE a.attrelid::bigint = $1 AND a.attnum > 0
                     AND NOT a.attisdropped AND (a.attfdwoptions IS NOT NULL OR NOT $2 AND EXISTS (
                         SELECT FROM pg_options_to_table(a.attoptions) WHERE left(option_name, 3) <> 'pg_'
                     ))
                 UNION ALL SELECT FROM pg_index i WHERE i.indrelid::bigint = $1
                     AND (NOT i.indisvalid OR NOT i.indisready OR NOT i.indislive OR i.indisreplident OR EXISTS (
                         SELECT FROM pg_depend d WHERE d.classid = 'pg_class'::regclass
                         AND d.objid = i.indexrelid AND d.deptype = 'e'
                     )))",
        )
        .bind(self.oid)
        .bind(self.materialized)
        .fetch_one(&mut *connection)
        .await?;
        if unsupported {
            return Err(DbAdminError::Plan(format!(
                "Cannot recreate ENUM-dependent view {view} with unsupported metadata"
            )));
        }
        let defaults: Vec<ViewDefault> = sqlx::query_as(
            "SELECT a.attname::text AS column, pg_get_expr(d.adbin, d.adrelid) AS expression,
                    format_type(a.atttypid, NULL) AS type_name,
                    n.nspname::text AS enum_schema, t.typname::text AS enum_name,
                    coalesce(a.atttypid = t.typarray, false) AS is_array,
                    (SELECT e.enumlabel::text FROM pg_enum e WHERE a.atttypid = t.oid AND e.enumtypid = t.oid
                     AND pg_get_expr(d.adbin, d.adrelid) = format('%L::%s', e.enumlabel, format_type(t.oid, NULL))) AS label
             FROM pg_attrdef d JOIN pg_attribute a ON a.attrelid = d.adrelid AND a.attnum = d.adnum
             LEFT JOIN pg_type t ON t.typtype = 'e' AND a.atttypid IN (t.oid, t.typarray)
             LEFT JOIN pg_namespace n ON n.oid = t.typnamespace
             WHERE d.adrelid::bigint = $1 AND NOT a.attisdropped ORDER BY d.adnum",
        )
        .bind(self.oid)
        .fetch_all(&mut *connection)
        .await?;
        for default in defaults {
            let column = ident(&default.column);
            let expression = default.expression(connection, replacements).await?;
            self.metadata.push(format!(
                "ALTER VIEW {view} ALTER COLUMN {column} SET DEFAULT {expression}"
            ));
        }
        let metadata: Vec<String> = sqlx::query_scalar(include_str!("view_metadata.sql"))
            .bind(self.oid)
            .fetch_all(&mut *connection)
            .await?;
        self.metadata.extend(metadata);
        let relation = if self.materialized {
            let metadata: Vec<String> = sqlx::query_scalar(include_str!("matview_metadata.sql"))
                .bind(self.oid)
                .fetch_all(&mut *connection)
                .await?;
            self.metadata.extend(metadata);
            Relation::MaterializedView
        } else {
            Relation::View
        };
        let selected = BTreeMap::from([(self.name.as_str(), relation)]);
        let access = relation_access::inspect(connection, &self.schema, &selected).await?;
        let access = access.get(&self.name).ok_or_else(|| {
            DbAdminError::Plan(format!("Missing privileges for ENUM-dependent view {view}"))
        })?;
        self.metadata.extend(
            access
                .statements(&self.schema, &self.name, None)?
                .into_iter()
                .map(|(_, sql)| sql),
        );
        Ok(())
    }

    pub(super) fn detach(&self) -> String {
        let view = qualified(&self.schema, &self.name);
        let owner = ident(&self.owner);
        let kind = self.kind();
        let replacement = if self.rebuild {
            format!("DROP {kind} {view} RESTRICT")
        } else {
            format!(
                "CREATE OR REPLACE VIEW {view} AS SELECT {} WHERE false",
                self.placeholder_columns
            )
        };
        let unchanged = if self.rebuild {
            format!("{VIEW_FINGERPRINT} = {}", literal(&self.fingerprint))
        } else {
            // Compare the visible definition here. A preceding ENUM
            // replacement can change catalog OIDs without changing the view.
            let options = self
                .options
                .iter()
                .map(|option| literal(option))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "pg_get_userbyid(c.relowner)::text = {}
                 AND pg_get_viewdef(c.oid, false) = {}
                 AND ARRAY(SELECT unnest(c.reloptions) ORDER BY 1) = ARRAY[{options}]::text[]",
                literal(&self.owner),
                literal(&self.definition)
            )
        };
        // A no-op owner change locks this view alone. LOCK TABLE on a view
        // also locks its sources and requires privileges on unrelated joins.
        // Recheck the locked object before discarding its definition or metadata.
        format!(
            "DO {}",
            literal(&format!(
                "DECLARE original_row tid;
                 BEGIN
                     SELECT ctid INTO original_row FROM pg_class WHERE oid = {}::regclass AND oid::bigint = {};
                     IF NOT FOUND THEN RAISE EXCEPTION 'ENUM view changed since inspection'; END IF;
                     ALTER {kind} {view} OWNER TO {owner};
                     IF NOT EXISTS (
                         SELECT FROM pg_class c WHERE c.oid::bigint = {} AND c.ctid = original_row
                         AND {unchanged}
                     ) THEN RAISE EXCEPTION 'ENUM view changed since inspection'; END IF;
                     {replacement};
                 END",
                literal(&view),
                self.oid,
                self.oid,
            ))
        )
    }

    pub(super) fn restore(&self) -> impl Iterator<Item = String> + '_ {
        let view = qualified(&self.schema, &self.name);
        let options = self
            .option_sql
            .as_ref()
            .map_or_else(String::new, |options| format!(" WITH ({options})"));
        let definition = if self.materialized {
            let method = self
                .access_method
                .as_ref()
                .map_or_else(String::new, |method| format!(" USING {}", ident(method)));
            let tablespace = self
                .tablespace
                .as_ref()
                .map_or_else(String::new, |space| format!(" TABLESPACE {}", ident(space)));
            let query = self.definition.trim_end().trim_end_matches(';');
            format!(
                "CREATE MATERIALIZED VIEW {view}{method}{options}{tablespace} AS {query} WITH NO DATA"
            )
        } else {
            let command = if self.rebuild {
                "CREATE VIEW"
            } else {
                "CREATE OR REPLACE VIEW"
            };
            format!("{command} {view}{options} AS {}", self.definition)
        };
        std::iter::once(definition).chain(self.metadata.iter().cloned())
    }

    pub(super) fn refresh_data(&self) -> Option<String> {
        // Check the recreated query too, since its sources may have changed
        // during the migration. REFRESH executes with the restored owner.
        self.refresh.then(|| {
            let view = qualified(&self.schema, &self.name);
            let relation = format!("{}::regclass", literal(&view));
            let depends_on_foreign = foreign_dependencies(&relation);
            let message = literal(&self.foreign_dependency_error());
            format!("DO {}", literal(&format!(
                "BEGIN
                    IF ({depends_on_foreign}) THEN RAISE EXCEPTION USING MESSAGE = {message}; END IF;
                    REFRESH MATERIALIZED VIEW {view};
                 END"
            )))
        })
    }
}

impl ViewDefault {
    async fn expression(
        self,
        connection: &mut PgConnection,
        replacements: &[Replacement<'_>],
    ) -> Result<String, DbAdminError> {
        let Some(target) = replacements.iter().find(|ty| {
            self.enum_schema.as_deref() == Some(ty.schema)
                && self.enum_name.as_deref() == Some(ty.name)
        }) else {
            return Ok(self.expression);
        };
        let enum_type = qualified(target.schema, target.name);
        if let Some(label) = self.label {
            return Ok(format!(
                "{}::{enum_type}",
                literal(target.mapping.get(&label).unwrap_or(&label))
            ));
        }
        if let Some(value) = self
            .is_array
            .then(|| array_literal(&self.expression, &self.type_name))
            .flatten()
        {
            let expression = array_mapping("$1::text[]", &target.array_labels());
            let value: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT ({expression})::text")))
                .bind(value)
                .fetch_one(&mut *connection)
                .await?;
            return Ok(format!("{}::{enum_type}[]", literal(&value)));
        }
        Ok(self.expression)
    }
}

fn foreign_dependencies(relation: &str) -> String {
    format!(
        include_str!("view_foreign_dependencies.sql"),
        relation = relation
    )
}
