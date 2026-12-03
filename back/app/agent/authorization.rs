//! The manager is the durable approver of one-use agent operations.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query_scalar};

macro_rules! active_management {
    () => {
        "deleted_at IS NULL AND (user_id = $1 OR $2)"
    };
}

fn global_management(codes: &[String]) -> bool {
    codes.iter().any(|code| code == "AGENT_MANAGE_ALL")
}

/// Human resource-browser scope. Dialogue and team visibility confer no
/// management grant over another agent's connections.
pub async fn managed_for_read(
    connection: &mut PgConnection,
    agent: i32,
    user: i32,
    codes: &[String],
) -> Result<bool, Error> {
    query_scalar(concat!(
        "SELECT EXISTS (SELECT FROM public.agents WHERE ",
        active_management!(),
        " AND id = $3)"
    ))
    .bind(user)
    .bind(global_management(codes))
    .bind(agent)
    .fetch_one(connection)
    .await
}

/// Batched form of the same management policy. `None` grants every live
/// agent, never retired agents; `Some([])` grants none.
pub async fn managed_scope_for_read(
    connection: &mut PgConnection,
    user: i32,
    codes: &[String],
) -> Result<Option<Vec<i32>>, Error> {
    if global_management(codes) {
        return Ok(None);
    }
    query_scalar(concat!(
        "SELECT id FROM public.agents WHERE ",
        active_management!()
    ))
    .bind(user)
    .bind(false)
    .fetch_all(connection)
    .await
    .map(Some)
}

pub async fn lock_manager(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<i32>, Error> {
    query_scalar(
        "SELECT user_id FROM public.agents WHERE id = $1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
}
