//! Document-owned resource projections for an authorized page of Topics.
//! Topic placement and Memory graph links never grant access to the resource.

use std::{collections::BTreeSet, sync::LazyLock};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};

pub type TopicDocument = (String, String, String, Option<String>);
pub type TopicDataset = (String, String, String);

static DIRECT_DOCUMENTS: LazyLock<String> = LazyLock::new(|| {
    workflow_query(
        "AND d.topic_id = ANY($1::text[]::uuid[])
         AND d.document_format <> 'data' AND d.document_format = ANY($5::text[])",
        "SELECT d.topic_id::text, d.id::text, d.title, d.filename FROM readable d ORDER BY d.title, d.id",
    )
});

static DOCUMENT_IDENTITIES: LazyLock<String> = LazyLock::new(|| {
    workflow_query(
        "AND d.id = ANY($1::text[]::uuid[])",
        "SELECT d.id::text FROM readable d",
    )
});

/// Direct Topic placement, limited to the caller's effective Document formats.
/// `agents=None` means global management. An empty set only removes the
/// agent-side grant of access, never the active human's independent access.
pub async fn visible_topic_documents(
    db: &mut PgConnection,
    topics: &[String],
    user: i32,
    agents: Option<&[i32]>,
    process_admin: bool,
    active_formats: &[String],
) -> Result<Vec<TopicDocument>, Error> {
    if topics.is_empty() || active_formats.is_empty() {
        return Ok(Vec::new());
    }
    let rows = query(&DIRECT_DOCUMENTS)
        .bind(topics)
        .bind(user)
        .bind(agents)
        .bind(process_admin)
        .bind(active_formats)
        .fetch_all(db)
        .await?;
    rows.into_iter()
        .map(|r| Ok((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?, r.try_get(3)?)))
        .collect()
}

/// Authorize the exact Document IDs supplied by the graph owner. Unlike a
/// direct Topic catalogue this predicate does not filter by editor format.
/// `process_admin` is the current role's effective grant on this snapshot.
pub async fn visible_workflow_document_ids(
    db: &mut PgConnection,
    doc_ids: &[String],
    user: i32,
    agents: Option<&[i32]>,
    process_admin: bool,
) -> Result<BTreeSet<String>, Error> {
    if doc_ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    Ok(query_scalar(&DOCUMENT_IDENTITIES)
        .bind(doc_ids)
        .bind(user)
        .bind(agents)
        .bind(process_admin)
        .fetch_all(db)
        .await?
        .into_iter()
        .collect())
}

/// Data uses its principal-based ACL, not the historical Document global
/// shortcut. Only the canonical Data subtype participates in the catalogue.
pub async fn visible_topic_datasets(
    db: &mut PgConnection,
    topics: &[String],
    user: i32,
    agents: Option<&[i32]>,
) -> Result<Vec<TopicDataset>, Error> {
    if topics.is_empty() {
        return Ok(Vec::new());
    }
    let rows = query(DATASETS)
        .bind(topics)
        .bind(user)
        .bind(agents)
        .fetch_all(db)
        .await?;
    rows.into_iter()
        .map(|r| Ok((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?)))
        .collect()
}

fn workflow_query(selection: &str, output: &str) -> String {
    format!("{DOCUMENT_SELECTION} {selection} {DOCUMENT_RIGHTS} {output}")
}

const DOCUMENT_SELECTION: &str = "
WITH selected AS MATERIALIZED (
    SELECT d.id, d.topic_id, d.title, d.filename, d.owner_agent_id, d.owner_user_id, d.share_id,
           coalesce(s.global_access, 0) AS global_access, coalesce(s.group_access, 0) AS group_access,
           d.document_format = 'process' AND NOT (
               EXISTS (SELECT FROM public.agents owner WHERE owner.id = d.owner_agent_id AND owner.deleted_at IS NULL)
               OR EXISTS (SELECT FROM public.users owner WHERE owner.id = d.owner_user_id AND owner.is_active)
           ) AS orphan_process
    FROM public.documents d
    LEFT JOIN public.share_configs s ON s.id = d.share_id AND s.deleted_at IS NULL
    WHERE d.deleted_at IS NULL";

// Document `readable_item_for_agents_clause(None)` is structural, not a
// search for a live beneficiary. Preserve it separately from both exact
// agent admission (Chat) and Data's live principal calculation.
const DOCUMENT_RIGHTS: &str = "
), granted_teams AS MATERIALIZED (
    SELECT d.id, g.team_id FROM selected d JOIN public.share_grants g USING (share_id)
    WHERE g.team_id IS NOT NULL
    UNION ALL
    SELECT d.id, m.team_id FROM selected d JOIN public.team_users m ON m.user_id = d.owner_user_id
    WHERE d.group_access > 0
    UNION ALL
    SELECT d.id, m.team_id FROM selected d JOIN public.agent_teams m ON m.agent_id = d.owner_agent_id
    WHERE d.group_access > 0
), readable AS (
    SELECT d.* FROM selected d WHERE (
        EXISTS (SELECT FROM public.users u WHERE u.id = $2 AND u.is_active) AND (
            (d.orphan_process AND $4) OR (NOT d.orphan_process AND (
                d.owner_user_id = $2 OR d.global_access > 0
                OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND g.user_id = $2)
                OR EXISTS (SELECT FROM granted_teams g
                    JOIN public.agent_groups t ON t.id = g.team_id AND t.deleted_at IS NULL
                    JOIN public.team_users m ON m.team_id = t.id
                    WHERE g.id = d.id AND m.user_id = $2)
            ))
        )
    ) OR (NOT d.orphan_process AND (
        ($3::integer[] IS NULL AND (
            d.owner_agent_id IS NOT NULL OR d.global_access > 0 OR d.group_access > 0
            OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id
                        AND (g.agent_id IS NOT NULL OR g.team_id IS NOT NULL))
        )) OR (cardinality($3) > 0 AND (
            d.owner_agent_id = ANY($3) OR d.global_access > 0
            OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND g.agent_id = ANY($3))
            OR EXISTS (SELECT FROM granted_teams g
                JOIN public.agent_groups t ON t.id = g.team_id AND t.deleted_at IS NULL
                JOIN public.agent_teams m ON m.team_id = t.id
                JOIN public.agents a ON a.id = m.agent_id AND a.deleted_at IS NULL
                WHERE g.id = d.id AND a.id = ANY($3))
        ))
    ))
)";

const DATASETS: &str = "
WITH agents AS MATERIALIZED (
    SELECT id FROM public.agents a WHERE a.deleted_at IS NULL AND ($3::integer[] IS NULL OR a.id = ANY($3))
), memberships AS (
    SELECT m.team_id FROM public.team_users m WHERE m.user_id = $2
    UNION
    SELECT m.team_id FROM public.agent_teams m JOIN agents a ON a.id = m.agent_id
), teams AS MATERIALIZED (
    SELECT t.id FROM memberships m JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
)
SELECT d.topic_id::text, d.id::text, d.title FROM public.documents d
LEFT JOIN public.share_configs s ON s.id = d.share_id AND s.deleted_at IS NULL
WHERE d.topic_id = ANY($1::text[]::uuid[]) AND d.deleted_at IS NULL AND d.document_format = 'data'
  AND EXISTS (SELECT FROM public.users u WHERE u.id = $2 AND u.is_active)
  AND (d.owner_user_id = $2 OR ($3::integer[] IS NULL AND d.owner_agent_id IS NOT NULL)
       OR d.owner_agent_id = ANY($3) OR s.global_access > 0
       OR (s.id IS NOT NULL AND (
           EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND (
               g.user_id = $2 OR g.agent_id IN (SELECT id FROM agents) OR g.team_id IN (SELECT id FROM teams)))
           OR (s.group_access > 0 AND (
               EXISTS (SELECT FROM public.team_users m JOIN teams t ON t.id = m.team_id WHERE m.user_id = d.owner_user_id)
               OR EXISTS (SELECT FROM public.agent_teams m JOIN teams t ON t.id = m.team_id WHERE m.agent_id = d.owner_agent_id)
           ))
       )))
ORDER BY d.title, d.id";
