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

fn candidate_projection(output: &str) -> String {
    let (_, helpers) = include_str!("access.sql")
        .split_once("), teams AS (")
        .expect("Document ACL must supply its live-grant CTEs");
    format!(
        "WITH document AS (
           SELECT candidate.id, candidate.document_format, candidate.owner_user_id,
                  candidate.owner_agent_id, candidate.share_id, candidate.read_only,
                  candidate.global_access, candidate.group_access, candidate.orphan_process
        ), teams AS ({helpers}
        {output}"
    )
}
