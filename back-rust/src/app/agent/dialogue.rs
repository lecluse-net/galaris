//! Current human dialogue authority, independent of the calling HTTP role.

use sqlx::{Postgres, Transaction};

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
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1
         FROM public.agents agent JOIN public.users human ON human.id = $1 AND human.is_active
         WHERE agent.id = $3 AND agent.deleted_at IS NULL AND (agent.user_id = human.id
             OR EXISTS (SELECT 1 {UNRESTRICTED_DIALOGUE_GRANT})
             OR EXISTS (SELECT 1 {TEAM_DIALOGUE_GRANT}
                WHERE agent_membership.agent_id = agent.id AND human_membership.user_id = human.id)))",
    ))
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
    let manager = sqlx::query_scalar::<_, i32>(
        "SELECT agent.user_id
         FROM public.agents agent
         JOIN public.users human ON human.id = $2 AND human.is_active
         WHERE agent.id = $1 AND agent.deleted_at IS NULL
         FOR SHARE OF agent, human",
    )
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(manager) = manager else {
        return Ok(false);
    };
    if manager == user_id {
        return Ok(true);
    }

    if lock_unrestricted_dialogue(transaction, user_id, role_id).await? {
        return Ok(true);
    }

    let team_grant = sqlx::query_scalar::<_, i32>(&format!(
        "SELECT team.id {TEAM_DIALOGUE_GRANT}
         WHERE agent_membership.agent_id = $1 AND human_membership.user_id = $2
         ORDER BY team.id LIMIT 1
         FOR SHARE OF agent_membership, team, human_membership",
    ))
    .bind(agent_id)
    .bind(user_id)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(team_grant.is_some())
}

/// Read candidates together from the same authorized catalogue transaction.
pub(crate) async fn human_dialogue_scope(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
) -> Result<Vec<i32>, sqlx::Error> {
    let unrestricted = lock_unrestricted_dialogue(transaction, user_id, role_id).await?;
    sqlx::query_scalar(&format!(
        "SELECT agent.id
         FROM public.agents agent JOIN public.users human ON human.id = $1 AND human.is_active
         WHERE agent.deleted_at IS NULL AND (agent.user_id = human.id OR $2 OR EXISTS (
             SELECT 1 {TEAM_DIALOGUE_GRANT}
             WHERE agent_membership.agent_id = agent.id AND human_membership.user_id = human.id
         ))",
    ))
    .bind(user_id)
    .bind(unrestricted)
    .fetch_all(&mut **transaction)
    .await
}

async fn lock_unrestricted_dialogue(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i32>(&format!(
        "SELECT assignment.id {UNRESTRICTED_DIALOGUE_GRANT}
         ORDER BY assignment.id LIMIT 1
         FOR SHARE OF assignment, role_grant, privilege",
    ))
    .bind(user_id)
    .bind(role_id)
    .fetch_optional(&mut **transaction)
    .await?
    .is_some())
}
