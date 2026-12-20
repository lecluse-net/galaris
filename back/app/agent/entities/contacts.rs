//! Scoped pickers and participant checks for live agent contacts.
use sqlx::PgConnection;

/// A picker may present every agent in scope. Never retain the result per user.
pub(crate) async fn managed_options(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<(i32, String, String, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,first_name || ' ' || last_name,code,avatar IS NOT NULL
         FROM public.agents WHERE deleted_at IS NULL AND (user_id=$1 OR $2)
         ORDER BY first_name,last_name,id",
    )
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await
}

pub(crate) async fn managed_driver_options(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    drivers: &[&str],
) -> Result<Vec<(i32, String, String, String)>, sqlx::Error> {
    if drivers.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id,code,btrim(first_name || ' ' || last_name),agent_driver
         FROM public.agents WHERE deleted_at IS NULL AND agent_driver=ANY($1)
           AND ($2 OR user_id=$3) ORDER BY first_name,last_name,id",
    )
    .bind(drivers)
    .bind(global)
    .bind(user)
    .fetch_all(db)
    .await
}

/// A delegated peer must be distinct, live, and outside the installation
/// assistant role. Lock its active owner before checking shared membership.
pub(crate) async fn lock_delegation_peer(
    db: &mut PgConnection,
    agent: i32,
    target: i32,
    user: i32,
    team: bool,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH recipient AS MATERIALIZED (
           SELECT a.id,a.user_id FROM public.agents a
           JOIN public.agents caller ON caller.id=$2 AND caller.user_id=$3 AND caller.deleted_at IS NULL
           JOIN public.users u ON u.id=a.user_id AND u.is_active
           WHERE a.id=$1 AND a.id<>$2 AND a.deleted_at IS NULL
             AND NOT EXISTS (SELECT FROM public.params WHERE name=$5
               AND btrim(value) IN ($1::integer::text,$2::integer::text) FOR SHARE)
           FOR SHARE OF a,u,caller
         )
         SELECT user_id FROM recipient WHERE NOT $4 OR EXISTS (
           SELECT FROM public.agent_team_peers
           WHERE agent_id=$2 AND peer_id=recipient.id FOR SHARE
         )",
    )
    .bind(target)
    .bind(agent)
    .bind(user)
    .bind(team)
    .bind(crate::app::agent::defaults::PARAMETER)
    .fetch_optional(db)
    .await
}

/// Membership visibility is computed under the caller's locked team scope.
pub(crate) async fn lock_team_members(
    db: &mut PgConnection,
    team: i32,
    agents: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if agents.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT a.id FROM public.agent_teams m
         JOIN public.agents a ON a.id=m.agent_id AND a.deleted_at IS NULL
         WHERE m.team_id=$1 AND a.id=ANY($2) ORDER BY a.id FOR SHARE OF m,a",
    )
    .bind(team)
    .bind(agents)
    .fetch_all(db)
    .await
}

pub(crate) async fn label_in(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT trim(concat_ws(' ',first_name,last_name)) FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// A visible participant always has a display label, even with no name.
pub(crate) async fn lock_presentation(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(String, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT coalesce(nullif(trim(first_name||' '||last_name),''),code),avatar IS NOT NULL
         FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_label(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    lock_label_in(db, id, None).await
}

pub(crate) async fn lock_managed_label(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<Option<String>, sqlx::Error> {
    lock_label_in(db, id, (!global).then_some(user)).await
}

async fn lock_label_in(
    db: &mut PgConnection,
    id: i32,
    manager: Option<i32>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT trim(concat_ws(' ',first_name,last_name)) FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND ($2::integer IS NULL OR user_id=$2) FOR SHARE",
    )
    .bind(id)
    .bind(manager)
    .fetch_optional(db)
    .await
}
