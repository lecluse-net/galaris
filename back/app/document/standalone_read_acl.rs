//! Live ACLs for Document resources and their Data specialization.

use galaris_database::{Error, PgConnection, Row, query};

/// Scope belongs to the access credential's live role, never to the Agent
/// whose data is requested. None permits all live managed Agents.
pub struct Caller<'a> {
    pub user: i32,
    pub managed_agents: Option<&'a [i32]>,
    pub dataset_admin: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Rights {
    pub(super) agent: Option<i32>,
    pub(super) owner: bool,
    pub(super) read: bool,
    pub(super) write: bool,
}

pub(super) struct Resource {
    pub(super) format: String,
    pub(super) rights: Vec<Rights>,
}

/// Resolve principals before fetching any content, source references or
/// history. The caller uses the same read snapshot for the eventual result.
pub(super) async fn resource(
    db: &mut PgConnection,
    id: &str,
    user: i32,
    agents: Option<&[i32]>,
) -> Result<Option<Resource>, Error> {
    let rows = query(RIGHTS)
        .bind(id)
        .bind(user)
        .bind(agents)
        .fetch_all(db)
        .await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let format = first.try_get("document_format")?;
    let rights = rows
        .iter()
        .map(|row| {
            Ok(Rights {
                agent: row.try_get("agent_id")?,
                owner: row.try_get("owner")?,
                read: row.try_get("can_read")?,
                write: row.try_get("can_write")?,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Some(Resource { format, rights }))
}

// Data's union of live human and managed Agent principals is the logical
// union of per-principal rights. Document presents the chosen actor's rights
// instead. The rule is identical for live content and retained history.
const RIGHTS: &str = "
WITH policy AS MATERIALIZED (
    SELECT d.document_format, d.share_id, d.owner_agent_id, d.owner_user_id, d.read_only,
           s.global_access, s.group_access
    FROM public.documents d
    JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
    WHERE d.id=$1::text::uuid AND d.deleted_at IS NULL AND d.document_format<>'process'
), actors AS (
    SELECT NULL::int AS agent_id, u.id AS user_id FROM public.users u WHERE u.id=$2 AND u.is_active
    UNION ALL
    SELECT a.id, NULL::int FROM public.agents a
    WHERE a.deleted_at IS NULL AND ($3::int[] IS NULL OR a.id=ANY($3))
), owner_teams AS MATERIALIZED (
    SELECT m.team_id FROM policy p JOIN public.agent_teams m ON m.agent_id=p.owner_agent_id
    UNION
    SELECT m.team_id FROM policy p JOIN public.team_users m ON m.user_id=p.owner_user_id
)
SELECT p.document_format, a.agent_id, access.owner,
       (access.owner OR p.global_access>=1 OR access.read_grant OR
        (p.group_access>=1 AND access.shares_owner_team)) AS can_read,
       NOT p.read_only AND (access.owner OR p.global_access>=2 OR access.write_grant OR
        (p.group_access>=2 AND access.shares_owner_team)) AS can_write
FROM policy p CROSS JOIN actors a
CROSS JOIN LATERAL (
    WITH memberships AS MATERIALIZED (
        SELECT t.id FROM public.agent_groups t WHERE t.deleted_at IS NULL AND (
            EXISTS (SELECT FROM public.agent_teams m WHERE m.team_id=t.id AND m.agent_id=a.agent_id)
            OR EXISTS (SELECT FROM public.team_users m WHERE m.team_id=t.id AND m.user_id=a.user_id)
        )
    ), matching_grants AS MATERIALIZED (
        SELECT g.can_write FROM public.share_grants g WHERE g.share_id=p.share_id AND (
            g.user_id=a.user_id OR g.agent_id=a.agent_id OR g.team_id IN (SELECT id FROM memberships)
        )
    )
    SELECT coalesce(a.agent_id=p.owner_agent_id OR a.user_id=p.owner_user_id, false) AS owner,
           EXISTS (SELECT FROM matching_grants) AS read_grant,
           EXISTS (SELECT FROM matching_grants WHERE can_write) AS write_grant,
           EXISTS (SELECT FROM memberships m JOIN owner_teams o ON o.team_id=m.id) AS shares_owner_team
) access
ORDER BY a.agent_id NULLS FIRST";
