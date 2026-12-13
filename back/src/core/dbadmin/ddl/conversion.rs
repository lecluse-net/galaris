use sqlx::PgConnection;

use super::{Kind, Object};
use crate::core::dbadmin::DbAdminError;

#[derive(sqlx::FromRow)]
struct Definition {
    name: String,
    definition: String,
    owner: String,
    comment: Option<String>,
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<Object>, DbAdminError> {
    let rows: Vec<Definition> = sqlx::query_as(
        "SELECT c.conname::text AS name,
                format('%sFOR %L TO %L FROM %I.%I',
                       CASE WHEN c.condefault THEN 'DEFAULT ' ELSE '' END,
                       pg_encoding_to_char(c.conforencoding),
                       pg_encoding_to_char(c.contoencoding),
                       procedure_schema.nspname, procedure.proname) AS definition,
                pg_get_userbyid(c.conowner)::text AS owner,
                obj_description(c.oid, 'pg_conversion') AS comment
         FROM pg_conversion c
         JOIN pg_namespace n ON n.oid = c.connamespace
         JOIN pg_proc procedure ON procedure.oid = c.conproc::oid
         JOIN pg_namespace procedure_schema ON procedure_schema.oid = procedure.pronamespace
         WHERE n.nspname = $1 AND NOT EXISTS (
             SELECT FROM pg_depend d WHERE d.classid = 'pg_conversion'::regclass
                  AND d.objid = c.oid AND d.deptype = 'e'
         )",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Object {
            kind: Kind::Conversion,
            name: row.name,
            parent: None,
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
            statistics_target: None,
            parent_schema: None,
            aggregate_access: None,
            routine_language: None,
            routine_access: None,
            type_access: None,
            base_type: None,
            range_dependencies: None,
            text_search: None,
        })
        .collect())
}

pub(super) fn definition_parts(definition: &str) -> Option<(bool, &str)> {
    let definition = definition.trim_start();
    let (keyword, arguments) = definition.split_once(char::is_whitespace)?;
    let (is_default, body) = if keyword.eq_ignore_ascii_case("DEFAULT") {
        (true, arguments.trim_start())
    } else {
        (false, definition)
    };
    let (keyword, encodings_and_routine) = body.split_once(char::is_whitespace)?;
    (keyword.eq_ignore_ascii_case("FOR") && !encodings_and_routine.trim().is_empty())
        .then_some((is_default, body))
}
