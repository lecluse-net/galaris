//! Both Team screens consume the same compact directory. All other pickers
//! resolve a caller-specific scope in PostgreSQL and never retain the result.
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgExecutor, PgPool, types::Json};

use crate::{
    app::agent::dialogue,
    core::{authorize, store::Store, user::team::Team, user::Actor},
};

#[derive(FromRow)]
pub(in crate::app::agent) struct Entry {
    pub(in crate::app::agent) id: i32,
    pub(in crate::app::agent) label: String,
    pub(in crate::app::agent) code: String,
    pub(in crate::app::agent) manager_user_id: i32,
    pub(in crate::app::agent) has_avatar: bool,
    pub(in crate::app::agent) teams: Json<Vec<Team>>,
    pub(super) updated_at: Option<DateTime<Utc>>,
    pub(super) driver: Option<String>,
}

static SELECTION: LazyLock<String> =
    LazyLock::new(|| dialogue::with_contacts(include_str!("selection.sql")));

pub(super) async fn select(
    db: impl PgExecutor<'_>,
    viewer: Option<i32>,
    global: bool,
    manager: Option<i32>,
    timestamps: bool,
    drivers: bool,
) -> Result<Vec<Entry>, sqlx::Error> {
    sqlx::query_as(SELECTION.as_str())
        .bind(viewer)
        .bind(global)
        .bind(manager)
        .bind(timestamps)
        .bind(drivers)
        .fetch_all(db)
        .await
}

static DIRECTORY: Store<(), Vec<Entry>> = Store::new(
    &["agents", "agent_teams", "agent_groups"],
    1,
    1024 * 1024,
    |_, rows| {
        if rows.len() > 500 {
            return usize::MAX;
        }
        let bytes = size_of::<Vec<Entry>>()
            .saturating_add(rows.capacity().saturating_mul(size_of::<Entry>()));
        rows.iter().fold(bytes, |sum, row| {
            let bytes = sum
                .saturating_add(row.label.capacity())
                .saturating_add(row.code.capacity())
                .saturating_add(row.driver.as_ref().map_or(0, String::capacity))
                .saturating_add(row.teams.capacity().saturating_mul(size_of::<Team>()));
            row.teams
                .iter()
                .fold(bytes, |sum, team| sum.saturating_add(team.name.capacity()))
        })
    },
);

/// A directory entry cannot establish membership, ownership, or a grant.
/// Check the live Team grant after any wait on the shared load. A caller
/// without Team access cannot start a full directory read on a cold pool.
pub(in crate::app::agent) async fn teams(
    pool: &PgPool,
    actor: &Actor,
) -> Result<Option<Arc<Vec<Entry>>>, sqlx::Error> {
    let rows = DIRECTORY
        .get_optional(pool, (), || async {
            if !authorize::check_any(pool, actor, super::TEAM_ACCESS).await? {
                return Ok(None);
            }
            select(pool, None, false, None, false, false)
                .await
                .map(Some)
        })
        .await?;
    if rows.is_none() || !authorize::check_any(pool, actor, super::TEAM_ACCESS).await? {
        return Ok(None);
    }
    Ok(rows)
}
