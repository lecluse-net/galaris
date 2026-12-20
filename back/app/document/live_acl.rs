use sqlx::{PgConnection, Postgres, Transaction};

use crate::core::{authorize, user::Actor};

pub(super) const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const SCOPE: &[&str] = &["AGENT_MANAGE_ALL", "PROCESS_ADMIN"];

/// Request-local privileges only. The resource SQL still checks live grants
/// and whether the caller can act for a selected Agent.
pub(super) struct Reader {
    pub global: bool,
    pub admin: bool,
    pub edit: bool,
    pub process_admin: bool,
}

impl Reader {
    pub(super) async fn load(
        db: &mut PgConnection,
        actor: &Actor,
    ) -> Result<Option<Self>, sqlx::Error> {
        let grants = authorize::granted_codes_in(db, actor, &[READ, SCOPE].concat()).await?;
        Ok(Self::from_grants(grants))
    }

    pub(super) async fn lock(
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
    ) -> Result<Option<Self>, sqlx::Error> {
        let grants = authorize::lock_granted_codes_in(
            tx, actor.user.id, actor.role_id, &[READ, SCOPE].concat(),
        ).await?;
        Ok(Self::from_grants(grants))
    }

    fn from_grants(grants: std::collections::BTreeSet<String>) -> Option<Self> {
        READ.iter().any(|code| grants.contains(*code)).then(|| Self {
            global: grants.contains("AGENT_MANAGE_ALL"),
            admin: grants.contains("DOCUMENT_ADMIN"),
            edit: grants.contains("DOCUMENT_EDIT"),
            process_admin: grants.contains("PROCESS_ADMIN"),
        })
    }
}

pub(super) async fn lock_management(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
) -> Result<(bool, bool), sqlx::Error> {
    let grants = authorize::lock_granted_codes_in(tx, actor.user.id, actor.role_id, SCOPE).await?;
    Ok((grants.contains("AGENT_MANAGE_ALL"), grants.contains("PROCESS_ADMIN")))
}

/// Catalogue queries exclude orphan processes. Resolve the same actors as
/// access.sql once, then use each principal's indexed share list. Detailed
/// actor arrays are still built only for the requested page.
pub(super) fn catalogue_rights() -> String {
    let (actors, _) = candidate_helpers()
        .split_once("), permissions AS (")
        .expect("Document ACL must supply its candidate selectors");
    format!(
        "WITH actors AS MATERIALIZED ({actors}), grants AS (
             SELECT e.share_id,e.can_write FROM actors a
             JOIN public.share_effective_access e ON e.user_id=a.user_id
             UNION ALL
             SELECT e.share_id,e.can_write FROM actors a
             JOIN public.share_effective_access e ON e.agent_id=a.agent_id
         )
         SELECT share_id,bool_or(can_write) AS can_write FROM grants GROUP BY share_id"
    )
}

/// Apply the same live policy as the single-Document resolver to an outer
/// `candidate` row. Bind parameters $2 through $6 exactly as for access.sql.
pub(super) fn candidate_subquery() -> String {
    candidate_projection(
        "SELECT COALESCE(max(level) > 0, false) AS allowed,
            NOT candidate.read_only AND COALESCE(max(level) >= 2, false) AS can_write,
            (COALESCE(candidate.owner_user_id = $2, false) OR
              EXISTS (SELECT FROM candidates WHERE agent_id = candidate.owner_agent_id)) AS can_manage_owner
         FROM permissions",
    )
}

/// Expose exact actors for a page of readable documents, using the same rules.
pub(super) fn candidate_rights_subquery() -> String {
    candidate_projection(
        "SELECT COALESCE(max(level) > 0, false) AS allowed,
            NOT candidate.read_only AND COALESCE(max(level) >= 2, false) AS can_write,
            (COALESCE(candidate.owner_user_id = $2, false) OR
              EXISTS (SELECT FROM candidates WHERE agent_id = candidate.owner_agent_id)) AS can_manage_owner,
            COALESCE(bool_or(agent_id IS NULL AND level > 0), false) AS human_read,
            NOT candidate.read_only AND COALESCE(bool_or(agent_id IS NULL AND level >= 2), false) AS human_write,
            COALESCE(array_agg(agent_id ORDER BY agent_id)
              FILTER (WHERE agent_id IS NOT NULL AND level > 0), ARRAY[]::integer[]) AS agent_ids,
            COALESCE(array_agg(agent_id ORDER BY agent_id)
              FILTER (WHERE agent_id IS NOT NULL AND NOT candidate.read_only AND level >= 2), ARRAY[]::integer[]) AS writable_agent_ids
         FROM permissions",
    )
}

/// Choose the human writer first, otherwise the first writable managed Agent.
pub(super) fn candidate_editor_subquery() -> String {
    candidate_projection(
        "SELECT agent_id FROM permissions
         WHERE NOT candidate.read_only AND level >= 2 ORDER BY agent_id NULLS FIRST LIMIT 1",
    )
}

/// Cached grants and structural references, bound to just the selected Agent as $1.
/// A caller must separately establish its authority to act on behalf of that Agent.
pub(crate) fn agent_graph_references_sql() -> String {
    include_str!("agent_graph_references.sql").to_owned()
}

/// Browse also needs to check live parent provenance before exposing structure.
/// The caller supplies the source owner's fixed SQL for `source.metadata`.
pub(crate) fn agent_browse_graph_references_sql(evidence_sql: &str) -> String {
    let provenance =
        include_str!("browse_provenance.sql").replace("/* source admission */", evidence_sql);
    include_str!("agent_graph_references.sql").replace("/* source decision */ 1", &provenance)
}

pub(super) fn agent_access() -> String {
    let (_, rest) = include_str!("access.sql")
        .split_once("), candidates AS (")
        .expect("Document ACL must supply its candidate selectors");
    let (_, permissions) = rest
        .split_once("), permissions AS (")
        .expect("Document ACL must supply its permission evaluator");
    let exact_agent_helpers = format!(
        "
            SELECT a.id AS agent_id, NULL::integer AS user_id, false AS orphan_admin
            FROM public.agents a WHERE a.id = $1 AND a.deleted_at IS NULL
        ), permissions AS ({permissions}"
    );
    project_candidate(
        &exact_agent_helpers,
        "SELECT level > 0 AS allowed, NOT candidate.read_only AND level = 2 AS can_write
         FROM permissions",
    )
}

fn candidate_helpers() -> &'static str {
    include_str!("access.sql")
        .split_once("), candidates AS (")
        .expect("Document ACL must supply its cached permission CTEs")
        .1
}

fn candidate_projection(output: &str) -> String {
    project_candidate(candidate_helpers(), output)
}

fn project_candidate(helpers: &str, output: &str) -> String {
    format!(
        "WITH document AS (
           SELECT candidate.id, candidate.document_format, candidate.owner_user_id,
                  candidate.owner_agent_id, candidate.share_id, candidate.read_only,
                  candidate.global_access, candidate.group_access, candidate.orphan_process
        ), candidates AS ({helpers}
        {output}"
    )
}

/// A Work receipt may be returned to its human requester. Both principals
/// must independently be able to see the same resource in this statement.
pub(super) fn work_read_subquery() -> String {
    work_access("SELECT count(*)=2 AND bool_and(COALESCE(level,0)>0) AS allowed FROM permissions")
}

pub(super) fn work_write_subquery() -> String {
    work_access("SELECT count(*)=2 AND bool_and(COALESCE(level,0)=2) AS allowed FROM permissions")
}

pub(super) fn work_sharing_subquery() -> String {
    work_access(
        "SELECT count(*)=2 AND bool_and(COALESCE(level,0)>0) AS allowed,
        COALESCE(bool_or(agent_id=$3 AND level>=2),false) AS agent_write FROM permissions",
    )
}

fn work_access(projection: &str) -> String {
    let (_, rest) = include_str!("access.sql")
        .split_once("), candidates AS (")
        .expect("candidate ACL");
    let (_, permissions) = rest
        .split_once("), permissions AS (")
        .expect("permission ACL");
    let helpers=format!("
        SELECT NULL::integer AS agent_id,u.id AS user_id,false AS orphan_admin FROM public.users u WHERE u.id=$2 AND u.is_active
        UNION ALL SELECT a.id,NULL::integer,false FROM public.agents a WHERE a.id=$3 AND a.deleted_at IS NULL
    ), permissions AS ({permissions}");
    project_candidate(&helpers, projection)
}
