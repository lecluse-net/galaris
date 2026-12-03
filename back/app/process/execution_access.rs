//! Current Process ACL and launcher authorization for the native server.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};

pub struct Caller {
    pub user: i32,
    pub manages_all_agents: bool,
    pub process_admin: bool,
}

/// Keep selection of an Agent independent from privileges on a definition.
pub async fn managed_agent(
    db: &mut PgConnection,
    caller: &Caller,
    id: i32,
    write: bool,
) -> Result<bool, Error> {
    let tail = if write { " FOR SHARE" } else { "" };
    let statement = format!(
        "SELECT id FROM public.agents
        WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3){tail}"
    );
    Ok(query_scalar::<_, i32>(&statement)
        .bind(id)
        .bind(caller.user)
        .bind(caller.manages_all_agents)
        .fetch_optional(db)
        .await?
        .is_some())
}

pub(crate) struct Definition {
    pub(crate) id: i32,
    pub(crate) workflow: String,
    pub(crate) title: String,
    pub(crate) xml: String,
    pub(crate) revision: i32,
    pub(crate) archived: bool,
}

pub(crate) async fn definition(
    db: &mut PgConnection,
    code: &str,
    caller: &Caller,
) -> Result<Option<Definition>, Error> {
    // Sharing and team edits use the exclusive form of the same policy lock.
    // Holding it through insertion prevents admission against a revoked ACL.
    query("SELECT pg_catalog.pg_advisory_xact_lock_shared(1195656264, 0)")
        .execute(&mut *db)
        .await?;
    let row = query(
        "SELECT d.id,d.engine_process_id,d.label,d.bpmn_xml,d.revision,d.archived
         FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id
         WHERE d.code=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND s.code='galaris'
         FOR SHARE OF d,s",
    )
    .bind(code)
    .fetch_optional(&mut *db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let id = row.try_get("id")?;
    if !allowed(db, id, caller, None, false).await? {
        return Ok(None);
    }
    Ok(Some(Definition {
        id,
        workflow: row.try_get("engine_process_id")?,
        title: row.try_get("label")?,
        xml: row.try_get("bpmn_xml")?,
        revision: row.try_get("revision")?,
        archived: row.try_get("archived")?,
    }))
}

/// The same live policy is consulted for a definition and its historical runs.
/// An explicit Agent changes the actor, not just the visible agent filter.
pub(crate) async fn allowed(
    db: &mut PgConnection,
    definition: i32,
    caller: &Caller,
    agent: Option<i32>,
    write: bool,
) -> Result<bool, Error> {
    query_scalar(
        "WITH principals AS (
           SELECT id FROM public.agents WHERE deleted_at IS NULL AND
             (($4::integer IS NOT NULL AND id=$4) OR ($4 IS NULL AND (user_id=$2 OR $3)))
         ), membership AS (
           SELECT team.id FROM public.agent_groups team
           WHERE team.deleted_at IS NULL AND (
             EXISTS (SELECT 1 FROM public.team_users u WHERE u.team_id=team.id AND $4 IS NULL AND u.user_id=$2)
             OR EXISTS (SELECT 1 FROM public.agent_teams a JOIN principals p ON p.id=a.agent_id WHERE a.team_id=team.id))
         )
         SELECT EXISTS (
           SELECT 1 FROM public.process_definitions d
           LEFT JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'
           WHERE d.id=$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL
             AND EXISTS (SELECT 1 FROM public.users u WHERE u.id=$2 AND u.is_active)
             AND (
               ($4 IS NULL AND $5)
               OR (
                 (EXISTS (SELECT 1 FROM public.agents owner WHERE owner.id=d.agent_id AND owner.deleted_at IS NULL)
                  OR EXISTS (SELECT 1 FROM public.users owner WHERE owner.id=d.owner_user_id AND owner.is_active))
                 AND (
                   ($4 IS NULL AND d.owner_user_id=$2)
                   OR d.agent_id IN (SELECT id FROM principals)
                   OR d.global_access >= $6
                   OR c.global_access >= $6
                   OR (c.group_access >= $6 AND EXISTS (
                       SELECT 1 FROM membership t
                       WHERE EXISTS (SELECT 1 FROM public.agent_teams a WHERE a.team_id=t.id AND a.agent_id=d.agent_id)
                          OR EXISTS (SELECT 1 FROM public.team_users u WHERE u.team_id=t.id AND u.user_id=d.owner_user_id)
                   ))
                   OR EXISTS (
                     SELECT 1 FROM public.share_grants g WHERE g.share_id=c.id AND ($6=1 OR g.can_write)
                       AND (g.agent_id IN (SELECT id FROM principals) OR g.team_id IN (SELECT id FROM membership)
                         OR ($4 IS NULL AND g.user_id=$2))
                   )
                 )
               )
             )
         )",
    ).bind(definition).bind(caller.user).bind(caller.manages_all_agents)
        .bind(agent).bind(caller.process_admin).bind(if write { 2 } else { 1 }).fetch_one(db).await
}
