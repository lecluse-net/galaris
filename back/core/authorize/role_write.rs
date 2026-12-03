//! Shared role and grant storage. Authorize owns the protected admin role.

use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query, query_scalar};
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
pub struct Role {
    id: i32,
    code: String,
    display_name: Option<String>,
}

pub struct Patch {
    pub code: Option<String>,
    pub display_name: Option<Option<String>>,
}

pub enum Outcome<T> {
    Saved(T),
    Missing,
    Duplicate,
    Protected,
    Assigned,
}

fn role(row: PgRow) -> Result<Role, Error> {
    Ok(Role {
        id: row.try_get("id")?,
        code: row.try_get("code")?,
        display_name: row.try_get("display_name")?,
    })
}

async fn locked_role(tx: &mut Transaction<'_, Postgres>, id: i32) -> Result<Option<Role>, Error> {
    query("SELECT id,code,display_name FROM public.roles WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .map(role)
        .transpose()
}

/// A new role must not acquire inferred historical grants from DbAdmin.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    code: &str,
    name: Option<&str>,
) -> Result<Outcome<Role>, Error> {
    let result = query("INSERT INTO public.roles (code,display_name,domain_privileges_initialized_at,functional_isolation_initialized_at)
        VALUES ($1,$2,now(),now()) ON CONFLICT (code) DO NOTHING RETURNING id,code,display_name")
        .bind(code).bind(name).fetch_optional(&mut **tx).await?;
    match result {
        Some(row) => Ok(Outcome::Saved(role(row)?)),
        None => Ok(Outcome::Duplicate),
    }
}

pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    patch: Patch,
) -> Result<Outcome<Role>, Error> {
    let Some(previous) = locked_role(tx, id).await? else {
        return Ok(Outcome::Missing);
    };
    let code = patch.code.as_deref().unwrap_or(&previous.code);
    if previous.code == "admin" && previous.code != code {
        return Ok(Outcome::Protected);
    }
    if code != previous.code
        && query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM public.roles WHERE code=$1)")
            .bind(code)
            .fetch_one(&mut **tx)
            .await?
    {
        return Ok(Outcome::Duplicate);
    }
    let display = match patch.display_name {
        Some(value) => value,
        None => previous.display_name,
    };
    let saved = query("UPDATE public.roles SET code=$2,display_name=$3 WHERE id=$1 RETURNING id,code,display_name")
        .bind(id).bind(code).bind(display).fetch_one(&mut **tx).await?;
    Ok(Outcome::Saved(role(saved)?))
}

/// A role with live assignments cannot be deleted. Keep those grants and
/// return an explicit conflict instead of the legacy ORM's failed write.
/// The role's exclusive lock also excludes a concurrent FK-backed assignment.
pub async fn remove(tx: &mut Transaction<'_, Postgres>, id: i32) -> Result<Outcome<()>, Error> {
    let Some(existing) = locked_role(tx, id).await? else {
        return Ok(Outcome::Missing);
    };
    if existing.code == "admin" {
        return Ok(Outcome::Protected);
    }
    if query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM public.assignments WHERE role_id=$1 AND deleted_at IS NULL)",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok(Outcome::Assigned);
    }
    // Keep the historical cascade for already archived links.
    query("DELETE FROM public.roles WHERE id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(Outcome::Saved(()))
}

#[derive(Clone, Copy)]
pub enum GrantChange {
    Add,
    Remove,
}

pub async fn grants(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    privilege_ids: &[i64],
    change: GrantChange,
) -> Result<Outcome<Value>, Error> {
    let Some(current) = locked_role(tx, id).await? else {
        return Ok(Outcome::Missing);
    };
    if current.code == "admin" && matches!(change, GrantChange::Remove) && !privilege_ids.is_empty()
    {
        return Ok(Outcome::Protected);
    }
    match change {
        GrantChange::Add => query("INSERT INTO public.role_privileges (role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE id=ANY($2::bigint[]) ORDER BY id ON CONFLICT DO NOTHING")
            .bind(id).bind(privilege_ids).execute(&mut **tx).await?,
        GrantChange::Remove => query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=ANY($2::bigint[])")
            .bind(id).bind(privilege_ids).execute(&mut **tx).await?,
    };
    let projected = crate::administration_read::role(tx, id)
        .await?
        .ok_or_else(|| Error::Protocol("Role vanished during grant projection".to_owned()))?;
    Ok(Outcome::Saved(projected))
}
