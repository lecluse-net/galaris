use sqlx::PgConnection;

use super::{Kind, Object};
use crate::core::dbadmin::DbAdminError;

#[derive(sqlx::FromRow)]
struct Definition {
    name: String,
    collation: bool,
    definition: String,
    owner: String,
    comment: Option<String>,
    target: Option<i16>,
    parent: Option<String>,
    parent_schema: Option<String>,
}

pub async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<Object>, DbAdminError> {
    let rows: Vec<Definition> = sqlx::query_as(
        "WITH namespace AS (SELECT oid FROM pg_namespace WHERE nspname = $1)
         SELECT c.collname::text AS name, true AS collation,
             format('(PROVIDER = %s, ', CASE c.collprovider
                WHEN 'b' THEN 'builtin' WHEN 'i' THEN 'icu' ELSE 'libc' END)
             || CASE WHEN c.collprovider = 'c'
                THEN format('LC_COLLATE = %L, LC_CTYPE = %L', c.collcollate, c.collctype)
                ELSE format('LOCALE = %L', c.colllocale) END
             || format(', DETERMINISTIC = %s', c.collisdeterministic::text)
             || CASE WHEN c.collicurules IS NOT NULL THEN format(', RULES = %L', c.collicurules) ELSE '' END
             || ')' AS definition,
             pg_get_userbyid(c.collowner)::text AS owner,
             obj_description(c.oid, 'pg_collation') AS comment,
             NULL::smallint AS target, NULL::text AS parent, NULL::text AS parent_schema
         FROM pg_collation c JOIN namespace n ON n.oid = c.collnamespace
         WHERE c.collencoding IN (-1, pg_char_to_encoding(getdatabaseencoding()))
           AND c.collprovider IN ('b', 'c', 'i') AND NOT EXISTS (
               SELECT FROM pg_depend d WHERE d.classid = 'pg_collation'::regclass
               AND d.objid = c.oid AND d.deptype = 'e'
           )
         UNION ALL
         SELECT s.stxname::text, false,
             pg_get_statisticsobjdef(s.oid), pg_get_userbyid(s.stxowner)::text,
             obj_description(s.oid, 'pg_statistic_ext'),
             CASE WHEN s.stxstattarget >= 0 THEN s.stxstattarget END,
             parent.relname::text, NULLIF(pn.nspname::text, $1)
         FROM pg_statistic_ext s JOIN namespace n ON n.oid = s.stxnamespace
         JOIN pg_class parent ON s.stxrelid = parent.oid
         JOIN pg_namespace pn ON pn.oid = parent.relnamespace
         WHERE NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_statistic_ext'::regclass
                           AND d.objid = s.oid AND d.deptype = 'e')",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Object {
            kind: if row.collation {
                Kind::Collation
            } else {
                Kind::ExtendedStatistics
            },
            name: row.name,
            parent: row.parent,
            identity_arguments: None,
            definition: row.definition,
            sequence_owner: None,
            trigger_mode: None,
            materialized_unpopulated: false,
            access_method: None,
            storage_options: None,
            view_metadata: None,
            tablespace: None,
            owner: Some(row.owner),
            comment: row.comment,
            statistics_target: row.target,
            parent_schema: row.parent_schema,
            aggregate_access: None,
            routine_access: None,
            routine_language: None,
            type_access: None,
            base_type: None,
            range_dependencies: None,
            text_search: None,
        })
        .collect())
}
