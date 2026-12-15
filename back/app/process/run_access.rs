//! Live Process sharing rules for ordinary and scheduled run reads.

// $2 is the human viewer, $3 is global Agent management, $4 is an optional
// already authorized acting Agent, and $5 is the viewer's PROCESS_ADMIN grant.
pub(super) const PRINCIPALS: &str = "WITH principals AS (
            SELECT id FROM public.agents WHERE deleted_at IS NULL AND
                (($4::integer IS NOT NULL AND id=$4) OR ($4 IS NULL AND (user_id=$2 OR $3)))
         )";

pub(super) const SHARE_CONFIG: &str =
    "LEFT JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'";

macro_rules! native_acl {
    ($write:literal) => {
        concat!("(($4 IS NULL AND $5) OR EXISTS (
            SELECT FROM public.share_effective_access e WHERE e.share_id=c.id", $write, "
              AND (e.agent_id IN (SELECT id FROM principals)
                   OR ($4 IS NULL AND e.user_id=$2))
        ))")
    };
}

pub(super) const NATIVE_ACL: &str = native_acl!("");
pub(super) const NATIVE_WRITE_ACL: &str = native_acl!(" AND e.can_write");

/// Apply only after authorizing the exact run. Administrative and delegated
/// reads depend on the current session, not a persistent file grant.
pub(super) fn file_scope() -> String {
    let delegation = crate::app::services::process_administration_sql().replace("$1", "$4");
    format!("{PRINCIPALS}, readable_files AS (
        SELECT l.id FROM public.process_run_files l JOIN public.process_runs r ON r.id=l.run_id
        CROSS JOIN LATERAL ({delegation}) permission
        WHERE l.run_id=$1 AND l.deleted_at IS NULL AND r.deleted_at IS NULL AND (
            l.file_id IS NULL OR l.uri IS DISTINCT FROM 'galaris://processes/runs/'||r.id||'/attachments/'||l.file_id
            OR ($4 IS NULL AND $5)
            OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated)
            OR EXISTS (SELECT FROM public.file_context_access rights
                WHERE rights.file_id=l.file_id AND rights.in_process
                  AND (rights.agent_id IN (SELECT id FROM principals)
                       OR ($4 IS NULL AND rights.user_id=$2))))
    )")
}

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
