//! Stored Agent dialogue policy, independent of the calling HTTP role.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query_scalar};

/// Current dialogue grants for an authenticated human. The caller supplies
/// the effective codes of the selected HTTP role, not every assigned role.
pub async fn human_scope_for_read(
    connection: &mut PgConnection,
    human: i32,
    codes: &[String],
) -> Result<Vec<i32>, Error> {
    query_scalar(
        "SELECT a.id FROM public.agents a
         WHERE a.deleted_at IS NULL AND (a.user_id = $1 OR $2 OR EXISTS (
             SELECT FROM public.agent_teams am
             JOIN public.agent_groups g ON g.id = am.team_id AND g.deleted_at IS NULL
             JOIN public.team_users um ON um.team_id = g.id AND um.user_id = $1
             WHERE am.agent_id = a.id
         ))
         ORDER BY a.id",
    )
    .bind(human)
    .bind(codes.iter().any(|code| code == "AGENT_MANAGE_ALL"))
    .fetch_all(connection)
    .await
}

/// Task driver of one live Agent, consumed after the calling domain's
/// resource admission. No configuration or model credentials are projected.
pub async fn task_driver_for_read(
    connection: &mut PgConnection,
    agent: i32,
) -> Result<Option<String>, Error> {
    query_scalar("SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL")
        .bind(agent)
        .fetch_optional(connection)
        .await
}

/// Hold the dialogue grant used by a Chat Choice until its owning effect and
/// the Messenger receipt commit. The caller has already locked any grant
/// for the selected role's AGENT_MANAGE_ALL.
pub async fn lock_human_dialogue_for_choice(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    human: i32,
    role_all: bool,
) -> Result<bool, Error> {
    let active_manager: Option<i32> = query_scalar(
        "SELECT a.user_id FROM public.agents a
         JOIN public.users u ON u.id=$2 AND u.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a,u",
    ).bind(agent).bind(human).fetch_optional(&mut **tx).await?;
    let Some(manager) = active_manager else { return Ok(false) };
    if role_all || manager == human {
        return Ok(true);
    }
    let grant: Option<i32> = query_scalar(
        "SELECT am.agent_id FROM public.agent_teams am
         JOIN public.agent_groups g ON g.id=am.team_id AND g.deleted_at IS NULL
         JOIN public.team_users um ON um.team_id=g.id AND um.user_id=$2
         WHERE am.agent_id=$1 ORDER BY g.id LIMIT 1 FOR SHARE OF am,g,um",
    ).bind(agent).bind(human).fetch_optional(&mut **tx).await?;
    Ok(grant.is_some())
}

pub async fn allows_human(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    human: i32,
) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM public.agents a JOIN public.users u ON u.id = $2 AND u.is_active
           WHERE a.id = $1 AND a.deleted_at IS NULL AND (
               a.user_id = u.id OR EXISTS (
                   SELECT 1 FROM public.assignments assignment
                   JOIN public.role_privileges rp ON rp.role_id = assignment.role_id
                   JOIN public.privileges p ON p.id = rp.privilege_id
                   WHERE assignment.user_id = u.id AND assignment.deleted_at IS NULL AND p.code = 'AGENT_MANAGE_ALL'
               ) OR EXISTS (
                   SELECT 1 FROM public.agent_teams am
                   JOIN public.agent_groups g ON g.id = am.team_id AND g.deleted_at IS NULL
                   JOIN public.team_users um ON um.team_id = g.id AND um.user_id = u.id
                   WHERE am.agent_id = a.id
               )
           )
        )",
    )
    .bind(agent)
    .bind(human)
    .fetch_one(&mut **tx)
    .await
}

pub async fn allows_peer(
    tx: &mut Transaction<'_, Postgres>,
    sender: i32,
    recipient: i32,
    sender_scope: &str,
    recipient_scope: &str,
) -> Result<bool, Error> {
    if !matches!(sender_scope, "team" | "all") || !matches!(recipient_scope, "team" | "all") {
        return Ok(false);
    }
    query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM public.agents sender CROSS JOIN public.agents recipient
           WHERE sender.id = $1 AND recipient.id = $2
             AND sender.deleted_at IS NULL AND recipient.deleted_at IS NULL
             AND ($1 = $2 OR NOT EXISTS(
                 SELECT 1 FROM public.params WHERE name = 'galaris.agent_id' AND value IN ($1::int::text, $2::int::text)
             ))
             AND ($3 OR $1 = $2 OR EXISTS (
                 SELECT 1 FROM public.agent_teams a JOIN public.agent_teams b ON a.team_id = b.team_id
                 JOIN public.agent_groups g ON g.id = a.team_id AND g.deleted_at IS NULL
                 WHERE a.agent_id = $1 AND b.agent_id = $2
             ))
        )",
    )
    .bind(sender)
    .bind(recipient)
    .bind(sender_scope == "all")
    .fetch_one(&mut **tx)
    .await
}
