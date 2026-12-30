use sqlx::{PgConnection, types::Json};

use super::{
    acl::{self, Access},
    ident, literal,
};
use crate::core::dbadmin::DbAdminError;

pub(super) fn statement(access: &Access, schema: &str) -> Option<String> {
    acl::replace(
        &access.grants,
        &access.owner,
        &format!("SCHEMA {}", ident(schema)),
        &format!(
            "SELECT DISTINCT a.grantee FROM pg_namespace n
             CROSS JOIN LATERAL aclexplode(coalesce(n.nspacl, acldefault('n', n.nspowner))) a
             WHERE n.nspname = {}",
            literal(schema)
        ),
    )
}

pub async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Option<Access>, DbAdminError> {
    let access_sql = acl::catalog_access(
        "n.nspowner",
        "n.nspacl",
        'n',
        "obj_description(n.oid, 'pg_namespace')",
    );
    let access: Option<Json<Access>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {access_sql} FROM pg_namespace n WHERE n.nspname = $1"
    )))
    .bind(schema)
    .fetch_optional(connection)
    .await?;
    Ok(access.map(|Json(access)| access))
}
