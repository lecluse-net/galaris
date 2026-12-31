//! Settings administration needs current grants, values and prompt digests
//! in a single snapshot. Never share an administrator's response.
use std::{collections::BTreeSet, sync::OnceLock};

use sqlx::PgConnection;

use super::definitions::{Parameter, catalogue};

pub fn codes(write: bool) -> &'static [&'static str] {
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

pub async fn visible_in(
    db: &mut PgConnection,
    grants: &BTreeSet<String>,
) -> Result<Vec<(String, Option<String>, Option<String>)>, sqlx::Error> {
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
    .fetch_all(db)
    .await?;
    Ok(rows)
}

pub async fn lock(
    db: &mut PgConnection,
    name: &str,
) -> Result<Option<(Option<String>, Option<String>)>, sqlx::Error> {
    sqlx::query_as("SELECT value, default_digest FROM public.params WHERE name = $1 FOR UPDATE")
        .bind(name)
        .fetch_optional(db)
        .await
}

pub async fn save(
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
