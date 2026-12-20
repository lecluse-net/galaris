-- Use the same live policy for runtime, file and MCP projections. $1 is the
-- caller and $2 their documentation grant. Without the learning thresholds
-- ($3..$5) only shared packages can be selected.
WITH caller AS (
    SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
), learned AS (
    SELECT s.id FROM public.skills s
    JOIN caller a ON a.id=s.owner_agent_id
    JOIN public.agent_skills sa ON sa.skill_id=s.id AND sa.agent_id=a.id
    WHERE s.deleted_at IS NULL AND s.enabled AND s.learning_key IS NOT NULL AND sa.active
      AND s.learning_evidence_count >= $3 AND s.learning_score >= $4
    ORDER BY s.learning_score DESC,s.id LIMIT $5
), eligible AS (
    SELECT s.id,s.code,s.label,s.owner_agent_id,s.revision,s.system,s.enabled,
           coalesce(s.updated_at,s.created_at) AS modified
    FROM public.skills s CROSS JOIN caller a
    LEFT JOIN public.skill_categories c ON c.id=s.category_id AND c.deleted_at IS NULL
    LEFT JOIN public.agent_skill_categories sc ON sc.agent_id=a.id AND sc.category_id=c.id
    LEFT JOIN public.agent_skills sa ON sa.agent_id=a.id AND sa.skill_id=s.id
    WHERE s.deleted_at IS NULL AND s.enabled AND (
        (s.owner_agent_id IS NULL AND coalesce(sa.active,sc.active,s.global_enabled)
          AND (s.code<>'galaris-knowledge' OR $2))
        OR ($3::integer IS NOT NULL AND s.owner_agent_id=a.id AND sa.active
          AND (s.learning_key IS NULL OR s.id IN (SELECT id FROM learned)))
    )
)
