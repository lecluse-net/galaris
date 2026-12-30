use std::collections::BTreeMap;

use sqlx::{PgConnection, types::Json};

use super::{Kind, acl, literal};
use crate::core::dbadmin::DbAdminError;

pub(super) fn keyword(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Function => Some("FUNCTION"),
        Kind::Procedure => Some("PROCEDURE"),
        _ => None,
    }
}

pub(super) fn signature(kind: Kind, name: &str, arguments: &str) -> String {
    if kind != Kind::Procedure || arguments.is_empty() {
        return format!("{name}({arguments})");
    }

    // Explicit IN modes disambiguate a procedure's input signature from
    // another overload's full signature including OUT arguments. The
    // catalog's oidvectortypes output encloses identifiers in double quotes
    // when required. A comma inside quotes belongs to the type name.
    let mut quoted = false;
    let mut annotated = String::new();
    for argument in arguments.split_inclusive(|character| {
        if character == '"' {
            quoted = !quoted;
        }
        character == ',' && !quoted
    }) {
        annotated.push_str("IN ");
        annotated.push_str(argument.trim());
        if argument.ends_with(',') {
            annotated.push(' ');
        }
    }
    format!("{name}({annotated})")
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<(String, String), Routine>, DbAdminError> {
    let access = acl::catalog_access(
        "p.proowner",
        "p.proacl",
        'f',
        "obj_description(p.oid, 'pg_proc')",
    );
    let rows: Vec<(String, String, Json<acl::Access>, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT p.proname::text, oidvectortypes(p.proargtypes), {access},
           CASE WHEN l.lanispl AND l.oid >= 16384 AND NOT EXISTS (
              SELECT FROM pg_depend d WHERE d.classid = 'pg_language'::regclass
              AND d.objid = l.oid AND d.refclassid = 'pg_extension'::regclass AND d.deptype = 'e'
           ) THEN l.lanname::text END
         FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
         JOIN pg_language l ON l.oid = p.prolang
         WHERE n.nspname = $1 AND p.prokind IN ('f', 'p', 'w')
         AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass
                         AND d.objid = p.oid AND d.deptype = 'e')",
    )))
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, arguments, Json(access), language)| {
            ((name, arguments), Routine { access, language })
        })
        .collect())
}

pub(super) struct Routine {
    pub access: acl::Access,
    pub language: Option<String>,
}

pub(super) fn replace_grants(access: &acl::Access, target: &str, identity: &str) -> Option<String> {
    acl::replace(
        &access.grants,
        &access.owner,
        target,
        &format!(
            "SELECT DISTINCT a.grantee FROM pg_proc p
             CROSS JOIN LATERAL aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
             WHERE p.oid = {}::regprocedure",
            literal(identity)
        ),
    )
}
