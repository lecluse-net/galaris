//! Live Process sharing rules for ordinary and scheduled run reads.

// $2 is the human viewer, $3 is global Agent management, $4 is an optional
// already authorized acting Agent, and $5 is the viewer's PROCESS_ADMIN grant.
pub(super) const PRINCIPALS: &str = "WITH principals AS (
            SELECT id FROM public.agents WHERE deleted_at IS NULL AND
                (($4::integer IS NOT NULL AND id=$4) OR ($4 IS NULL AND (user_id=$2 OR $3)))
         ), membership AS (
            SELECT team.id FROM public.agent_groups team WHERE team.deleted_at IS NULL AND (
                EXISTS (SELECT FROM public.team_users u WHERE u.team_id=team.id AND $4 IS NULL AND u.user_id=$2)
                OR EXISTS (SELECT FROM public.agent_teams a JOIN principals p ON p.id=a.agent_id WHERE a.team_id=team.id))
         )";

pub(super) const SHARE_CONFIG: &str =
    "LEFT JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'";

// process_definitions.global_access is the immutable pre-migration snapshot.
// Only the current share config can grant public access.
macro_rules! native_acl {
    ($level:literal, $grant:literal) => {
        concat!("(($4 IS NULL AND $5) OR (
                (EXISTS (SELECT FROM public.agents own WHERE own.id=d.agent_id AND own.deleted_at IS NULL)
                 OR EXISTS (SELECT FROM public.users own WHERE own.id=d.owner_user_id AND own.is_active))
                AND (
                  ($4 IS NULL AND d.owner_user_id=$2) OR d.agent_id IN (SELECT id FROM principals)
                  OR c.global_access", $level, "
                  OR (c.group_access", $level, " AND EXISTS (SELECT FROM membership t WHERE
                    EXISTS (SELECT FROM public.agent_teams a WHERE a.team_id=t.id AND a.agent_id=d.agent_id)
                    OR EXISTS (SELECT FROM public.team_users u WHERE u.team_id=t.id AND u.user_id=d.owner_user_id)))
                  OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=c.id", $grant, " AND (
                    g.agent_id IN (SELECT id FROM principals) OR g.team_id IN (SELECT id FROM membership)
                    OR ($4 IS NULL AND g.user_id=$2)))
                )
           ))")
    };
}

pub(super) const NATIVE_ACL: &str = native_acl!(">=1", "");
pub(super) const NATIVE_WRITE_ACL: &str = native_acl!("=2", " AND g.can_write");

/// Shared human run scope. Projections may add their own joins and never
/// broaden the launcher or live definition policy.
pub(super) fn visible_run_query(columns: &'static str, extra_joins: &'static str) -> String {
    visible_run_projection(columns, extra_joins, "r.id = $1")
}

pub(super) fn visible_run_projection(columns: &'static str, extra_joins: &'static str, selection: &'static str) -> String {
    format!(
        "{PRINCIPALS}
         SELECT {columns}
         FROM public.process_runs r
         LEFT JOIN public.process_definitions d ON d.id = r.process_id
         {SHARE_CONFIG}
         {extra_joins}
         WHERE ({selection}) AND r.deleted_at IS NULL
           AND CASE WHEN r.engine_code <> 'galaris' THEN
                $3 OR r.launcher_agent_id IN (SELECT id FROM principals)
           ELSE d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL} END",
    )
}
