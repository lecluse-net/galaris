//! Current human dialogue authority, independent of the calling HTTP role.

use crate::core::authorize;
use sqlx::{PgConnection, Postgres, Transaction};
use std::sync::LazyLock;

const TEAM_DIALOGUE_GRANT: &str = "FROM public.agent_teams agent_membership
    JOIN public.agent_groups team ON team.id = agent_membership.team_id AND team.deleted_at IS NULL
    JOIN public.team_users human_membership ON human_membership.team_id = team.id";

const UNRESTRICTED_DIALOGUE_GRANT: &str = "FROM public.assignments assignment
    JOIN public.role_privileges role_grant ON role_grant.role_id = assignment.role_id
    JOIN public.privileges privilege ON privilege.id = role_grant.privilege_id
    WHERE assignment.user_id = $1 AND assignment.deleted_at IS NULL
      AND ($2::integer IS NULL OR assignment.role_id = $2)
      AND privilege.code = 'AGENT_MANAGE_ALL'";

/// A historical read checks the same contact authority in its read snapshot.
pub(crate) async fn human_dialogue_allowed(
    db: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
) -> Result<bool, sqlx::Error> {
    // Permission review must not wait on directory tables when the viewer's
    // dialogue is authorized by ownership. PostgreSQL takes relation locks
    // even on branches of an OR expression it does not ultimately evaluate.
    let manager = sqlx::query_scalar::<_, i32>(
        "SELECT agent.user_id
         FROM public.agents agent JOIN public.users human ON human.id = $2 AND human.is_active
         WHERE agent.id = $1 AND agent.deleted_at IS NULL",
    )
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **db)
    .await?;
    match manager {
        Some(manager) if manager == user_id => return Ok(true),
        None => return Ok(false),
        Some(_) => {}
    }
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1
         FROM public.agents agent JOIN public.users human ON human.id = $1 AND human.is_active
         WHERE agent.id = $3 AND agent.deleted_at IS NULL AND (agent.user_id = human.id
             OR EXISTS (SELECT 1 {UNRESTRICTED_DIALOGUE_GRANT})
             OR EXISTS (SELECT 1 {TEAM_DIALOGUE_GRANT}
                WHERE agent_membership.agent_id = agent.id AND human_membership.user_id = human.id)))",
    )))
    .bind(user_id)
    .bind(None::<i32>)
    .bind(agent_id)
    .fetch_one(&mut **db)
    .await
}

/// Hold the identity and the grant actually used until the caller commits its
/// admission. All assigned roles apply to background contact checks.
pub(crate) async fn lock_human_dialogue(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
) -> Result<bool, sqlx::Error> {
    lock_human_dialogue_for_role(transaction, agent_id, user_id, None).await
}

/// A request acting under a selected role can use a global dialogue grant
/// only from that role. Team and management authority still belong to the user.
pub(crate) async fn lock_human_dialogue_for_role(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
    role_id: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let Some(manager) = lock_participants(transaction, agent_id, user_id).await? else {
        return Ok(false);
    };
    if manager == user_id || lock_unrestricted_dialogue(transaction, user_id, role_id).await? {
        return Ok(true);
    }
    lock_team_contact(transaction, agent_id, user_id).await
}

/// Push delivery needs a single role granting both Chat and unrestricted
/// dialogue. Never combine unrelated role assignments to establish it.
pub(crate) async fn lock_role_contact(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
    roles: &[i32],
) -> Result<bool, sqlx::Error> {
    Ok(lock_contact_role(transaction, agent_id, user_id, roles).await?.is_some())
}

/// Recovery must keep the original preference order. Ownership or a team
/// grant admits the first candidate even if a later role grants global access.
pub(crate) async fn lock_contact_role(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
    roles: &[i32],
) -> Result<Option<i32>, sqlx::Error> {
    let Some(&first) = roles.first() else {
        return Ok(None);
    };
    let Some(manager) = lock_participants(transaction, agent_id, user_id).await? else {
        return Ok(None);
    };
    if manager == user_id {
        return Ok(Some(first));
    }
    let mut granted = authorize::lock_roles_for(transaction, user_id, "AGENT_MANAGE_ALL").await?;
    granted.sort_unstable();
    let global = roles.iter().copied().find(|role| granted.binary_search(role).is_ok());
    if global == Some(first) || lock_team_contact(transaction, agent_id, user_id).await? {
        return Ok(Some(first));
    }
    Ok(global)
}

/// A denied global grant was already checked in the caller's repeatable snapshot.
pub(super) async fn lock_local_contact(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
) -> Result<bool, sqlx::Error> {
    let Some(manager) = lock_participants(transaction, agent_id, user_id).await? else {
        return Ok(false);
    };
    Ok(manager == user_id || lock_team_contact(transaction, agent_id, user_id).await?)
}

async fn lock_participants(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    // Account mutations, including a Mail decision from Chat, already
    // hold the user when they need the agent. Pin the active user first
    // so a simultaneous dialogue check cannot hold the agent in reverse.
    sqlx::query_scalar(
        "WITH human AS MATERIALIZED (
             SELECT id FROM public.users WHERE id=$2 AND is_active FOR SHARE
         )
         SELECT agent.user_id FROM human CROSS JOIN public.agents agent
         WHERE agent.id=$1 AND agent.deleted_at IS NULL
         FOR SHARE OF agent",
    )
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **transaction)
    .await
}

async fn lock_team_contact(
    transaction: &mut Transaction<'_, Postgres>,
    agent_id: i32,
    user_id: i32,
) -> Result<bool, sqlx::Error> {
    let team_grant = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(format!(
        "SELECT team.id {TEAM_DIALOGUE_GRANT}
         WHERE agent_membership.agent_id = $1 AND human_membership.user_id = $2
         ORDER BY team.id LIMIT 1
         FOR SHARE OF agent_membership, team, human_membership",
    )))
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(team_grant.is_some())
}

/// Scope projections in PostgreSQL so paginated consumers and requests for a
/// single code need not materialize a user's full list of contact IDs.
/// The first two parameters are the viewer and their locked global grant.
pub(super) fn with_contacts(projection: &'static str) -> String {
    format!(
        "WITH contacts AS (
            SELECT agent.id
            FROM public.agents agent JOIN public.users human ON human.id = $1 AND human.is_active
            WHERE agent.deleted_at IS NULL AND (agent.user_id = human.id OR $2 OR EXISTS (
                SELECT 1 {TEAM_DIALOGUE_GRANT}
                WHERE agent_membership.agent_id = agent.id AND human_membership.user_id = human.id
            ))
         ) {projection}"
    )
}

/// Codes are the only fields needed by the compatibility models endpoint.
/// The caller pins its API and global grants together before entering here.
pub(super) async fn model_codes(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<String>, sqlx::Error> {
    static CODES: LazyLock<String> = LazyLock::new(|| with_contacts(
        "SELECT code FROM public.agents WHERE id IN (SELECT id FROM contacts) ORDER BY first_name,id",
    ));
    sqlx::query_scalar(CODES.as_str())
        .bind(user)
        .bind(global)
        .fetch_all(db)
        .await
}

#[derive(sqlx::FromRow)]
pub(super) struct RoutingAgent {
    pub(super) id: i32,
    pub(super) code: String,
    pub(super) driver: String,
    pub(super) name: String,
    pub(super) title: Option<String>,
}

/// Janus matches names across the live directory. A direct model request
/// selects only its exact code. Final admission still locks the chosen target.
pub(super) async fn routing_candidates(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    role: Option<i32>,
    code: Option<&str>,
) -> Result<Vec<RoutingAgent>, sqlx::Error> {
    // Unknown model strings used to be compared in Rust. Keep the same
    // no-match response for values PostgreSQL cannot store in varchar(50).
    if code.is_some_and(|code| code.contains('\0') || code.chars().nth(50).is_some()) {
        return Ok(Vec::new());
    }
    static DIRECTORY: LazyLock<String> = LazyLock::new(|| with_contacts(
        "SELECT id,code,agent_driver AS driver,
                btrim(concat_ws(' ',first_name,last_name)) AS name,job_title AS title
         FROM public.agents WHERE id IN (SELECT id FROM contacts)
           AND ($3::text IS NULL OR code=$3) ORDER BY first_name,id",
    ));
    let global = lock_unrestricted_dialogue(tx, user, role).await?;
    sqlx::query_as(DIRECTORY.as_str())
        .bind(user)
        .bind(global)
        .bind(code)
        .fetch_all(&mut **tx)
        .await
}

/// Read candidates together from the same authorized catalogue transaction.
pub(crate) async fn human_dialogue_scope(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
) -> Result<Vec<i32>, sqlx::Error> {
    let unrestricted = lock_unrestricted_dialogue(transaction, user_id, role_id).await?;
    static IDS: LazyLock<String> = LazyLock::new(|| with_contacts("SELECT id FROM contacts"));
    sqlx::query_scalar(IDS.as_str())
        .bind(user_id)
        .bind(unrestricted)
        .fetch_all(&mut **transaction)
        .await
}

/// Intersect the live dialogue scope with an already selected room page,
/// author list or set of readers without sending the whole directory back.
pub(crate) async fn human_dialogue_subset(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
    candidates: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let unrestricted = lock_unrestricted_dialogue(transaction, user_id, role_id).await?;
    static IDS: LazyLock<String> =
        LazyLock::new(|| with_contacts("SELECT id FROM contacts WHERE id=ANY($3)"));
    sqlx::query_scalar(IDS.as_str())
        .bind(user_id)
        .bind(unrestricted)
        .bind(candidates)
        .fetch_all(&mut **transaction)
        .await
}

async fn lock_unrestricted_dialogue(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
) -> Result<bool, sqlx::Error> {
    authorize::lock_any(transaction, user_id, role_id, &["AGENT_MANAGE_ALL"]).await
}
