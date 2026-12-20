//! Team labels for selectors. Never use these to establish membership, a
//! manager or a grant. Writers and membership-dependent projections use SQL.
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgPool};

use crate::core::store::Store;

#[derive(Clone, Deserialize, Serialize, FromRow)]
pub(crate) struct Team {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) order: i32,
}

/// Writers pin the whole selection before changing any memberships.
pub(crate) async fn lock_active(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT id FROM public.agent_groups WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Immutable references still need to survive an archive racing a delivery.
pub(crate) async fn lock_active_groups(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT id FROM public.agent_groups WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR SHARE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

const MAX_TEAMS: usize = 500;
const MAX_BYTES: usize = 512 * 1024;
const NAME_BYTES: usize = MAX_BYTES - size_of::<Catalogue>() - MAX_TEAMS * size_of::<Team>();
static TEAMS: Store<(), Catalogue> = Store::new(&["agent_groups"], 1, MAX_BYTES, |_, data| {
    let bytes = size_of::<Catalogue>();
    match data {
        Catalogue::Small(rows) => rows
            .iter()
            .fold(bytes.saturating_add(size_of_val(&**rows)), |sum, team| {
                sum.saturating_add(team.name.capacity())
            }),
        Catalogue::Paged => bytes,
    }
});

enum Catalogue {
    Small(Box<[Team]>),
    // Remember only the need for SQL pagination until the next mutation.
    Paged,
}

async fn select(pool: &PgPool, skip: i64, limit: i64) -> Result<Vec<Team>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT id,name,"order" FROM public.agent_groups WHERE deleted_at IS NULL
           ORDER BY "order",name,id LIMIT $1 OFFSET $2"#,
    )
    .bind(limit)
    .bind(skip)
    .fetch_all(pool)
    .await
}

async fn catalogue(pool: &PgPool) -> Result<Arc<Catalogue>, sqlx::Error> {
    TEAMS
        .get_or_try_init(pool, (), || async {
            // A name has no schema length limit. Only transfer and sort a
            // complete catalogue when it fits, even on a single group lookup.
            let rows = sqlx::query_as::<_, Team>(
                r#"WITH sample AS (
                   SELECT id,name,"order" FROM public.agent_groups WHERE deleted_at IS NULL LIMIT $1
               )
               SELECT id,name,"order" FROM sample
               WHERE (SELECT count(*) < $1 AND sum(octet_length(name)) <= $2 FROM sample)
               ORDER BY "order",name,id"#,
            )
            .bind(MAX_TEAMS as i64 + 1)
            .bind(NAME_BYTES as i64)
            .fetch_all(pool)
            .await?;
            Ok(if rows.is_empty() {
                Catalogue::Paged
            } else {
                Catalogue::Small(rows.into_boxed_slice())
            })
        })
        .await
}

pub(crate) async fn page(pool: &PgPool, skip: i64, limit: i64) -> Result<Vec<Team>, sqlx::Error> {
    match &*catalogue(pool).await? {
        Catalogue::Small(rows) => Ok(rows
            .iter()
            .skip(skip as usize)
            .take(limit as usize)
            .cloned()
            .collect()),
        Catalogue::Paged => select(pool, skip, limit).await,
    }
}

pub(crate) async fn get(pool: &PgPool, id: i32) -> Result<Option<Team>, sqlx::Error> {
    match &*catalogue(pool).await? {
        Catalogue::Small(rows) => Ok(rows.iter().find(|row| row.id == id).cloned()),
        Catalogue::Paged => sqlx::query_as(
            r#"SELECT id,name,"order" FROM public.agent_groups WHERE id=$1 AND deleted_at IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await,
    }
}
