//! Settings administration needs current grants, values and prompt digests
//! in a single snapshot. Never share an administrator's response.
use std::{collections::BTreeSet, sync::OnceLock};

use axum::http::HeaderMap;
use sqlx::{PgConnection, PgPool};

use super::definitions::{Parameter, catalogue};
use crate::core::{authorize, http::ApiError, user::Actor};

pub(super) fn codes(write: bool) -> &'static [&'static str] {
    static READ: OnceLock<Vec<&str>> = OnceLock::new();
    static EDIT: OnceLock<Vec<&str>> = OnceLock::new();
    let target = if write { &EDIT } else { &READ };
    target.get_or_init(|| {
        catalogue().iter()
            .filter_map(Parameter::privileges)
            .flat_map(|[read, edit]| [(!write).then_some(read), Some(edit)])
            .flatten()
            .collect::<BTreeSet<_>>()
            .into_iter().collect()
    })
}

pub(super) async fn visible(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Vec<(String, Option<String>, Option<String>)>, ApiError> {
    let mut tx = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let grants = authorize::granted_codes_in(&mut *tx, actor, codes(false)).await?;
    if grants.is_empty() {
        return Err(authorize::missing_privileges(headers, codes(false)));
    }
    let names: Vec<_> = catalogue().iter()
        .filter(|parameter| parameter.privileges().is_some_and(|policy| {
            policy.iter().any(|code| grants.contains(*code))
        }))
        .map(|parameter| parameter.name.as_str())
        .collect();
    let rows = sqlx::query_as(
        "SELECT name, value, default_digest FROM public.params WHERE name = ANY($1) ORDER BY name",
    )
    .bind(names)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

pub(crate) async fn lock(
    db: &mut PgConnection,
    name: &str,
) -> Result<Option<(Option<String>, Option<String>)>, sqlx::Error> {
    sqlx::query_as("SELECT value, default_digest FROM public.params WHERE name = $1 FOR UPDATE")
        .bind(name)
        .fetch_optional(db)
        .await
}

pub(crate) async fn save(
    db: &mut PgConnection,
    name: &str,
    value: Option<&str>,
    digest: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.params SET value = $2, default_digest = COALESCE($3, default_digest) WHERE name = $1",
    )
    .bind(name)
    .bind(value)
    .bind(digest)
    .execute(db)
    .await?;
    Ok(())
}
