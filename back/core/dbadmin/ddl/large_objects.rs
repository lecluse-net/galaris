use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    acl::{self, Access, Privilege},
    ident, literal, search_path,
};
use crate::core::dbadmin::{
    DbAdminError,
    driver::postgresql::large_objects::{self as driver, Content},
};

pub(super) type Archive = BTreeMap<u32, LargeObject>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LargeObject {
    access: Access,
    content: Content,
}

pub(super) async fn save(connection: &mut PgConnection) -> Result<Archive, DbAdminError> {
    search_path(connection, "pg_catalog").await?;
    let catalogue = access(connection, None).await?;
    if catalogue.is_empty() {
        return Ok(Archive::new());
    }
    let mut objects = driver::read(connection, None).await?;
    catalogue
        .into_iter()
        .map(|(oid, access)| {
            let content = objects.remove(&oid).unwrap_or_default();
            let oid = u32::try_from(oid)
                .map_err(|_| DbAdminError::Message("Invalid PostgreSQL large object OID"))?;
            Ok((oid, LargeObject { access, content }))
        })
        .collect()
}

pub(super) fn validate(objects: &Archive) -> Result<(), DbAdminError> {
    for (oid, object) in objects {
        if *oid == 0
            || !object.content.valid()
            || !object.access.valid_for(&[Privilege::Select, Privilege::Update])
        {
            return Err(DbAdminError::Plan(format!(
                "Invalid PostgreSQL large object {oid} in backup"
            )));
        }
    }
    Ok(())
}

pub(super) async fn restore(
    connection: &mut PgConnection,
    objects: &Archive,
) -> Result<(), DbAdminError> {
    if objects.is_empty() {
        return Ok(());
    }
    search_path(connection, "pg_catalog").await?;
    let selected: Vec<i64> = objects.keys().copied().map(i64::from).collect();
    let existing = access(connection, Some(&selected)).await?;
    if !existing.is_empty() {
        let oids: Vec<_> = existing.keys().copied().collect();
        let mut contents = driver::read(connection, Some(&oids)).await?;
        for (&oid, archived) in objects {
            let key = i64::from(oid);
            if let Some(access) = existing.get(&key)
                && (access != &archived.access
                    || !archived
                        .content
                        .same_data(&contents.remove(&key).unwrap_or_default()))
            {
                return Err(DbAdminError::Plan(format!(
                    "PostgreSQL large object {oid} already exists with different contents or access"
                )));
            }
        }
    }

    for (&oid, object) in objects {
        if !existing.contains_key(&i64::from(oid)) {
            driver::create(connection, oid, &object.content).await?;
            restore_access(connection, oid, &object.access).await?;
        }
    }
    Ok(())
}

async fn access(
    connection: &mut PgConnection,
    selected: Option<&[i64]>,
) -> Result<BTreeMap<i64, Access>, DbAdminError> {
    let description = acl::catalog_access(
        "m.lomowner",
        "m.lomacl",
        'L',
        "obj_description(m.oid, 'pg_largeobject')",
    );
    let rows = sqlx::query_as::<_, (i64, Json<Access>)>(sqlx::AssertSqlSafe(format!(
        "SELECT m.oid::bigint, {description}
         FROM pg_catalog.pg_largeobject_metadata m
         WHERE $1::bigint[] IS NULL OR m.oid IN (SELECT id::oid FROM unnest($1::bigint[]) AS id)"
    )))
    .bind(selected)
    .fetch_all(connection)
    .await?;
    Ok(rows.into_iter().map(|(oid, access)| (oid, access.0)).collect())
}

async fn restore_access(
    connection: &mut PgConnection,
    oid: u32,
    access: &Access,
) -> Result<(), DbAdminError> {
    let target = format!("LARGE OBJECT {oid}");
    if let Some(comment) = &access.comment {
        sqlx::query(sqlx::AssertSqlSafe(format!("COMMENT ON {target} IS {}", literal(comment))))
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER {target} OWNER TO {}",
        ident(&access.owner)
    )))
    .execute(&mut *connection)
    .await?;
    let existing_grantees = format!(
        "SELECT DISTINCT grant_entry.grantee
         FROM pg_catalog.pg_largeobject_metadata m,
              aclexplode(coalesce(m.lomacl, acldefault('L', m.lomowner))) AS grant_entry
         WHERE m.oid = {oid}::oid"
    );
    let grants = acl::replace(&access.grants, &access.owner, &target, &existing_grantees)
        .ok_or(DbAdminError::Message("Invalid PostgreSQL large object privileges"))?;
    sqlx::query(sqlx::AssertSqlSafe(grants.as_str())).execute(connection).await?;
    Ok(())
}
