use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgConnection;

use super::{DbAdminError, Definition, Manifest, Plan, ident, literal};

pub(super) fn validate(manifest: &Manifest) -> Result<(), DbAdminError> {
    let mut targets = BTreeSet::new();
    for (source, target) in &manifest.rename_roles {
        if manifest.roles.contains_key(source)
            || manifest.remove_roles.contains(source)
            || manifest.rename_roles.contains_key(target)
            || !targets.insert(target)
            || !manifest.roles.contains_key(target)
        {
            return Err(DbAdminError::Plan(format!(
                "A role rename from {source:?} to {target:?} needs a unique managed destination and an unmanaged source"
            )));
        }
    }
    Ok(())
}

pub(super) async fn plan(
    manifest: &Manifest,
    connection: &mut PgConnection,
    current: &BTreeMap<String, Definition>,
    plan: &mut Plan,
) -> Result<BTreeMap<String, String>, DbAdminError> {
    let mut aliases = BTreeMap::new();
    for (source, target) in &manifest.rename_roles {
        match (current.contains_key(source), current.contains_key(target)) {
            (false, true) => {}
            (true, true) => plan
                .blockers
                .push(format!("Role rename destination {target:?} already exists")),
            (false, false) => plan.blockers.push(format!(
                "Role rename source {source:?} and destination {target:?} are missing"
            )),
            (true, false) => {
                aliases.insert(source.clone(), target.clone());
            }
        }
    }
    if aliases.is_empty() {
        return Ok(aliases);
    }
    let (active, session, superuser): (String, String, bool) = sqlx::query_as(
        "SELECT current_user::text, session_user::text, rolsuper
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut *connection)
    .await?;
    if !superuser {
        plan.blockers.push(
            "Role renames require a PostgreSQL superuser to lock the shared catalogs and verify password preservation".into(),
        );
        return Ok(aliases);
    }
    for (source, target) in &aliases {
        if source == &active || source == &session {
            plan.blockers.push(format!(
                "Cannot rename the current or session role {source:?}"
            ));
            continue;
        }
        let (oid, md5, referenced): (i64, bool, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT oid::bigint, coalesce(left(rolpassword, 3) = 'md5', false),
                    {REFERENCED}
             FROM pg_authid WHERE rolname = $1",
        )))
        .bind(source)
        .fetch_one(&mut *connection)
        .await?;
        if md5 {
            plan.blockers.push(format!(
                "Cannot rename role {source:?} because PostgreSQL would clear its MD5 password"
            ));
        }
        if referenced {
            plan.blockers.push(format!(
                "Cannot rename role {source:?} while a session role setting refers to its old name"
            ));
        }
        if !md5 && !referenced {
            plan.steps.push(statement(source, target, oid));
        }
    }
    Ok(aliases)
}

const REFERENCED: &str =
    "EXISTS (SELECT FROM pg_db_role_setting s CROSS JOIN LATERAL unnest(s.setconfig) AS c(entry)
      WHERE c.entry IN ('role=' || rolname, 'session_authorization=' || rolname))";

fn statement(source: &str, target: &str, oid: i64) -> String {
    let source_name = literal(source);
    let rename = format!("ALTER ROLE {} RENAME TO {}", ident(source), ident(target));
    // This guard stays with the executable plan. Other PostgreSQL operators
    // can change passwords or session role defaults after the preview.
    let body = format!(
        "BEGIN
             LOCK TABLE pg_catalog.pg_authid, pg_catalog.pg_db_role_setting IN SHARE ROW EXCLUSIVE MODE;
             IF NOT EXISTS (
                 SELECT FROM pg_catalog.pg_authid
                 WHERE oid::bigint = {oid} AND rolname = {source_name}
                   AND NOT coalesce(left(rolpassword, 3) = 'md5', false)
                   AND NOT {REFERENCED}
             ) THEN
                 RAISE EXCEPTION 'Role changed or acquired a dependency before rename';
             END IF;
             {rename};
         END"
    );
    format!("DO {}", literal(&body))
}
