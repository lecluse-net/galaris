use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgConnection;

use super::qualified;
use crate::core::dbadmin::DbAdminError;

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct Relation {
    pub name: String,
    pub persistence: String,
    pub comment: Option<String>,
    pub access_method: Option<String>,
    pub inherits: sqlx::types::Json<Vec<(String, String)>>,
    pub partition_key: Option<String>,
    pub partition_bound: Option<String>,
    pub parent_schema: Option<String>,
    pub parent_table: Option<String>,
    pub row_security_enabled: bool,
    pub row_security_forced: bool,
    pub replica_identity: String,
    pub replica_index: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct Attribute {
    pub table_name: String,
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub identity: String,
    pub identity_sequence: Option<String>,
    pub generated: bool,
    pub collation: Option<String>,
    pub comment: Option<String>,
    pub storage: String,
    pub type_storage: String,
    pub compression: String,
    pub statistics_target: Option<i16>,
    pub planner_options: sqlx::types::Json<std::collections::BTreeMap<String, String>>,
    pub inherited_from: i16,
    pub local: bool,
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct CatalogObject {
    pub name: String,
    pub kind: String,
    pub parent: Option<String>,
    pub identity_arguments: Option<String>,
    pub definition: String,
    pub owner_table: Option<String>,
    pub owner_column: Option<String>,
    pub trigger_mode: Option<String>,
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct IncompletePartitionIndex {
    pub name: String,
    pub table_name: String,
    pub definition: String,
    pub partitioned: bool,
    pub valid: bool,
    pub parent_schema: Option<String>,
    pub parent_name: Option<String>,
    pub backing_constraint: Option<String>,
}

pub(in crate::core::dbadmin) async fn incomplete_partition_indexes(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<IncompletePartitionIndex>, DbAdminError> {
    Ok(sqlx::query_as(include_str!("incomplete_partition_indexes.sql"))
        .bind(schema)
        .fetch_all(connection)
        .await?)
}

pub async fn user_schemas(connection: &mut PgConnection) -> Result<Vec<String>, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT nspname::text FROM pg_namespace
         WHERE nspname <> 'information_schema' AND left(nspname, 3) <> 'pg_'
           AND has_schema_privilege(oid, 'USAGE') ORDER BY nspname",
    )
    .fetch_all(connection)
    .await?)
}

pub(in crate::core::dbadmin) async fn schema_exists(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<bool, DbAdminError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_namespace WHERE nspname = $1)")
            .bind(schema)
            .fetch_one(connection)
            .await?,
    )
}

pub(in crate::core::dbadmin) async fn contraction_blockers(
    connection: &mut PgConnection,
    identities: &[serde_json::Value],
) -> Result<Vec<String>, DbAdminError> {
    Ok(sqlx::query_scalar(include_str!("contraction.sql"))
        .bind(sqlx::types::Json(identities))
        .fetch_all(connection)
        .await?)
}

pub(in crate::core::dbadmin) async fn relations(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<Relation>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT c.relname::text AS name, c.relpersistence::text AS persistence,
            obj_description(c.oid, 'pg_class') AS comment, am.amname::text AS access_method,
            coalesce((
                SELECT jsonb_agg(jsonb_build_array(parent_ns.nspname, parent.relname) ORDER BY i.inhseqno)
                FROM pg_inherits i JOIN pg_class parent ON parent.oid = i.inhparent
                JOIN pg_namespace parent_ns ON parent_ns.oid = parent.relnamespace
                WHERE i.inhrelid = c.oid AND NOT c.relispartition
            ), '[]'::jsonb) AS inherits,
            pg_get_partkeydef(c.oid) AS partition_key,
            pg_get_expr(c.relpartbound, c.oid) AS partition_bound,
            pns.nspname::text AS parent_schema, p.relname::text AS parent_table,
            c.relrowsecurity AS row_security_enabled, c.relforcerowsecurity AS row_security_forced,
            CASE WHEN c.relkind IN ('r', 'p') THEN c.relreplident::text ELSE 'd' END AS replica_identity,
            (SELECT idx.relname::text FROM pg_index i JOIN pg_class idx ON idx.oid = i.indexrelid
                WHERE i.indrelid = c.oid AND i.indisreplident) AS replica_index
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_am am ON am.oid = c.relam
         LEFT JOIN pg_inherits part ON part.inhrelid = c.oid AND c.relispartition
         LEFT JOIN pg_class p ON p.oid = part.inhparent
         LEFT JOIN pg_namespace pns ON pns.oid = p.relnamespace
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f')
         AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e')",
    )
    .bind(schema)
    .fetch_all(&mut *connection)
    .await?)
}

pub(in crate::core::dbadmin) async fn attributes(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<Attribute>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT c.relname::text AS table_name, a.attname::text AS name,
            format_type(a.atttypid, a.atttypmod) AS data_type,
            NOT a.attnotnull AS nullable, pg_get_expr(d.adbin, d.adrelid) AS default,
            a.attidentity::text AS identity,
            CASE WHEN s.seqrelid IS NOT NULL THEN jsonb_build_object(
                'name', seq.relname, 'increment', s.seqincrement, 'minimum', s.seqmin,
                'maximum', s.seqmax, 'start', s.seqstart, 'cache', s.seqcache, 'cycle', s.seqcycle
            )::text END AS identity_sequence,
            a.attgenerated <> '' AS generated,
            CASE WHEN a.attcollation <> t.typcollation
                THEN format('%I.%I', cn.nspname, coll.collname) END AS collation,
            col_description(c.oid, a.attnum) AS comment,
            a.attstorage::text AS storage, t.typstorage::text AS type_storage,
            a.attcompression::text AS compression, a.attstattarget AS statistics_target,
            coalesce((SELECT jsonb_object_agg(o.option_name, o.option_value)
                      FROM pg_catalog.pg_options_to_table(a.attoptions) o
                      WHERE NOT starts_with(o.option_name, 'pg_')), '{}'::jsonb) AS planner_options,
            a.attinhcount AS inherited_from, a.attislocal AS local
         FROM pg_attribute a
         JOIN pg_class c ON c.oid = a.attrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_type t ON t.oid = a.atttypid
         LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
         LEFT JOIN pg_collation coll ON coll.oid = a.attcollation
         LEFT JOIN pg_namespace cn ON cn.oid = coll.collnamespace
         LEFT JOIN pg_depend owner ON owner.classid = 'pg_class'::regclass
            AND owner.refclassid = 'pg_class'::regclass AND owner.refobjid = c.oid
            AND owner.refobjsubid = a.attnum AND owner.deptype = 'i' AND a.attidentity <> ''
         LEFT JOIN pg_class seq ON seq.oid = owner.objid AND seq.relkind = 'S'
         LEFT JOIN pg_sequence s ON s.seqrelid = seq.oid
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f')
         AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
    )
    .bind(schema)
    .fetch_all(&mut *connection)
    .await?)
}

pub(in crate::core::dbadmin) async fn objects(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<CatalogObject>, DbAdminError> {
    let mut objects: Vec<CatalogObject> = sqlx::query_as(include_str!("objects.sql"))
        .bind(schema)
        .fetch_all(&mut *connection)
        .await?;
    let types: Vec<CatalogObject> = sqlx::query_as(include_str!("types.sql"))
        .bind(schema)
        .fetch_all(&mut *connection)
        .await?;
    objects.extend(types);
    Ok(objects)
}

pub(in crate::core::dbadmin) async fn policy_comments(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<(String, String), String>, DbAdminError> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT table_rel.relname::text, p.polname::text, d.description
         FROM pg_catalog.pg_policy p
         JOIN pg_catalog.pg_class table_rel ON table_rel.oid = p.polrelid
         JOIN pg_catalog.pg_namespace n ON n.oid = table_rel.relnamespace
         JOIN pg_catalog.pg_description d ON d.classoid = 'pg_catalog.pg_policy'::regclass
            AND d.objoid = p.oid AND d.objsubid = 0
         WHERE n.nspname = $1",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows.into_iter().map(|(table, policy, comment)| ((table, policy), comment)).collect())
}

pub(in crate::core::dbadmin) async fn base_types(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<(String, serde_json::Value)>, DbAdminError> {
    Ok(sqlx::query_as(include_str!("base_types.sql"))
        .bind(schema)
        .fetch_all(connection)
        .await?)
}

pub(in crate::core::dbadmin) async fn shell_types(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<(String, String, Option<String>)>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT t.typname::text, pg_catalog.pg_get_userbyid(t.typowner)::text,
                pg_catalog.obj_description(t.oid, 'pg_type')
         FROM pg_catalog.pg_type t
         JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
         WHERE n.nspname = $1 AND t.oid >= 16384 AND t.typtype = 'p' AND NOT t.typisdefined
         AND NOT EXISTS (
            SELECT FROM pg_catalog.pg_depend d WHERE d.classid = 'pg_catalog.pg_type'::regclass
            AND d.objid = t.oid AND d.deptype = 'e'
         )",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?)
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct RangeDependency {
    pub range_name: String,
    pub role: String,
    pub routine_schema: String,
    pub routine_name: String,
    pub routine_oid: i64,
}

pub(in crate::core::dbadmin) async fn range_dependencies(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<RangeDependency>, DbAdminError> {
    Ok(sqlx::query_as(include_str!("range_dependencies.sql"))
        .bind(schema)
        .fetch_all(connection)
        .await?)
}

pub(in crate::core::dbadmin) async fn routine_arguments(
    connection: &mut PgConnection,
    routines: &[i64],
) -> Result<Vec<(i64, String)>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT oid::bigint, pg_catalog.oidvectortypes(proargtypes)
         FROM pg_catalog.pg_proc WHERE oid = ANY($1::bigint[]::oid[])",
    )
    .bind(routines)
    .fetch_all(connection)
    .await?)
}

pub(in crate::core::dbadmin) fn type_removal_blockers(
    name: &str,
    type_kind: &str,
    callback_oids: &str,
) -> String {
    format!(
        include_str!("type_removal.sql"),
        name = super::literal(name),
        type_kind = super::literal(type_kind),
        callback_oids = callback_oids,
    )
}

pub(in crate::core::dbadmin) async fn serial_rename_defaults(
    connection: &mut PgConnection,
    old: &str,
    new: &str,
    table: &str,
    column: &str,
) -> Result<Option<(String, String)>, sqlx::Error> {
    let names: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT quote_ident($1), quote_ident($2), current_setting('standard_conforming_strings') = 'on'
         WHERE to_regclass($3) IS NULL AND ARRAY(
             SELECT d.objid
             FROM pg_depend d
             JOIN pg_class s ON s.oid = d.objid AND s.relkind = 'S'
             JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
             WHERE d.classid = 'pg_class'::regclass AND d.refclassid = 'pg_class'::regclass
               AND d.deptype IN ('a', 'i') AND a.attrelid = to_regclass($4) AND a.attname = $5
         ) = ARRAY[to_regclass($6)::oid]",
    )
    .bind(old)
    .bind(new)
    .bind(qualified("public", new))
    .bind(qualified("public", table))
    .bind(column)
    .bind(qualified("public", old))
    .fetch_optional(connection)
    .await?;
    Ok(names.map(|(old, new, standard_strings)| {
        let nextval = |name: String| {
            // Match pg_get_expr's simple quoting for a regclass constant.
            // quote_literal would emit E'...' for backslashes even in standard mode.
            let mut name = name.replace('\'', "''");
            if !standard_strings {
                name = name.replace('\\', "\\\\");
            }
            format!("nextval('{name}'::regclass)")
        };
        (nextval(old), nextval(new))
    }))
}

pub(in crate::core::dbadmin) async fn unpopulated_materialized_views(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeSet<String>, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relkind = 'm' AND NOT c.relispopulated",
    )
    .bind(schema)
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .collect())
}
