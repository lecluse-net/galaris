//! Current agent identities used by domain operations. These queries keep
//! the caller's snapshot and never reuse an authorization from another read.
use sqlx::{PgConnection, PgExecutor};

pub(super) mod contacts;
pub(super) mod profiles;

/// Read the manager of a non-archived agent without acquiring row locks.
pub(crate) async fn manager<'e>(
    db: impl PgExecutor<'e>,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Keep the agent's existence and management assignment stable until commit.
pub(crate) async fn lock_manager(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Also hold the manager's active account when acting on their behalf.
pub(crate) async fn lock_active_manager(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    Ok(lock_active_profile(db, id).await?.map(|(owner, _)| owner))
}

pub(crate) async fn lock_active_internal_manager(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    Ok(lock_owner(db, id, true).await?.map(|(owner, _)| owner))
}

pub(crate) async fn lock_active_profile(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(i32, Option<i32>)>, sqlx::Error> {
    lock_owner(db, id, false).await
}

async fn lock_owner(
    db: &mut PgConnection,
    id: i32,
    internal_only: bool,
) -> Result<Option<(i32, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.user_id,a.profile_id FROM public.agents a
         JOIN public.users u ON u.id=a.user_id AND u.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL
           AND (NOT $2 OR a.agent_driver='internal') FOR SHARE OF a,u",
    )
    .bind(id)
    .bind(internal_only)
    .fetch_optional(db)
    .await
}

/// Lock only the quota owner before the separate live-assignment check.
#[cfg(test)]
pub(crate) async fn lock_quota_owner(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT u.id FROM public.users u JOIN public.agents a ON a.user_id=u.id
         WHERE a.id=$1 AND u.is_active FOR NO KEY UPDATE OF u",
    )
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// Serialize approval or transfer with the current assignment generation.
pub(crate) async fn lock_approval_owner(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Option<(i32, i32)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT user_id,authorization_version FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// A global requester can manage an agent even if its owner is inactive.
/// Pin the requester and use their language for native execution.
pub(crate) async fn lock_requester_driver(
    db: &mut PgConnection,
    agent: i32,
    requester: i32,
    global: bool,
) -> Result<Option<(Option<String>, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT u.language,a.agent_driver FROM public.agents a
         JOIN public.users u ON u.id=$2 AND u.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL AND (a.user_id=$2 OR $3) FOR SHARE OF a,u",
    )
    .bind(agent)
    .bind(requester)
    .bind(global)
    .fetch_optional(db)
    .await
}

/// Scheduled work always requires both a live owner and a live requester.
/// A calendar event runs on behalf of the owner.
pub(crate) async fn lock_scheduled_requester(
    db: &mut PgConnection,
    agent: i32,
    requester: Option<i32>,
) -> Result<Option<(i32, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.user_id,u.language FROM public.agents a
         JOIN public.users o ON o.id=a.user_id AND o.is_active
         JOIN public.users u ON u.id=coalesce($2::integer,a.user_id) AND u.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a,o,u",
    )
    .bind(agent)
    .bind(requester)
    .fetch_optional(db)
    .await
}

/// The caller resolves the current role's global privilege. A global grant
/// never authorizes a missing or archived agent.
pub(crate) async fn managed<'e>(
    db: impl PgExecutor<'e>,
    id: i32,
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    Ok(manager(db, id)
        .await?
        .is_some_and(|owner| global || owner == user))
}

/// Resolve a whole document recipient scope in the current snapshot.
pub(crate) async fn managed_all(
    db: &mut PgConnection,
    ids: &[i32],
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    if ids.is_empty() {
        return Ok(true);
    }
    sqlx::query_scalar(
        "SELECT NOT EXISTS (
           SELECT FROM unnest($1::integer[]) selected(id)
           WHERE NOT EXISTS (
             SELECT FROM public.agents a WHERE a.id=selected.id AND a.deleted_at IS NULL
               AND (a.user_id=$2 OR $3)
           )
         )",
    )
    .bind(ids)
    .bind(user)
    .bind(global)
    .fetch_one(db)
    .await
}

/// Lock only an authorized agent, so out-of-scope requests never hold its row.
pub(crate) async fn lock_managed(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    Ok(lock_managed_manager(db, id, user, global).await?.is_some())
}

/// Reserve a live agent for previously authorized work. Recovery must skip
/// agents already held by admissions instead of stalling unrelated workers.
pub(crate) async fn lock_live_for_update(
    db: &mut PgConnection,
    id: i32,
    skip_locked: bool,
) -> Result<bool, sqlx::Error> {
    let sql = if skip_locked {
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE SKIP LOCKED"
    } else {
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE"
    };
    Ok(sqlx::query_scalar::<_, i32>(sql)
        .bind(id)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// Serialize creations for one agent without blocking unrelated foreign keys.
pub(crate) async fn lock_managed_for_update(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
         AND (user_id=$2 OR $3) FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// Verify every participant and lock managers in a stable agent order.
pub(crate) async fn lock_managed_active(
    db: &mut PgConnection,
    ids: &[i32],
    user: i32,
    global: bool,
) -> Result<bool, sqlx::Error> {
    if ids.is_empty() {
        return Ok(true);
    }
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let granted = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.agents a
         JOIN public.users u ON u.id=a.user_id AND u.is_active
         WHERE a.id=ANY($1) AND a.deleted_at IS NULL AND (a.user_id=$2 OR $3)
         ORDER BY a.id FOR SHARE OF a,u",
    )
    .bind(&ids)
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await?;
    Ok(granted == ids)
}

/// Document ownership represents a manager separately from the existence
/// of the recipient, including when several recipients change together.
pub(crate) async fn lock_managed_manager(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
         AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_managed_managers(
    db: &mut PgConnection,
    ids: &[i32],
    user: i32,
    global: bool,
) -> Result<Vec<(i32, Option<i32>)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id,user_id FROM public.agents WHERE id=ANY($1) AND deleted_at IS NULL
         AND (user_id=$2 OR $3) ORDER BY id FOR SHARE",
    )
    .bind(ids)
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await
}

/// Resolve the browser policy while holding the same lock as its mutations.
pub(crate) async fn lock_manager_language(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.user_id, coalesce(nullif(u.language,''),(SELECT value FROM public.params
         WHERE name='DEFAULT_LANGUAGE'),'en') FROM public.agents a
         JOIN public.users u ON u.id=a.user_id WHERE a.id=$1 AND a.deleted_at IS NULL
         FOR NO KEY UPDATE OF a",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_authorization_version(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT authorization_version FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn owned_ids(db: &mut PgConnection, user: i32) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM public.agents WHERE user_id=$1 AND deleted_at IS NULL")
        .bind(user)
        .fetch_all(db)
        .await
}

/// Reserve a stable scope for a manager refreshing connection assignments.
pub(crate) async fn lock_managed_ids(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.agents WHERE deleted_at IS NULL AND (user_id=$1 OR $2)
         ORDER BY id FOR UPDATE",
    )
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await
}

/// Ownership recovery must distinguish a retired owner from a missing one.
pub(crate) async fn lock_skill_owners(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<Vec<(i32, Option<i32>, bool)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id,user_id,deleted_at IS NULL FROM public.agents
         WHERE id=ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}
