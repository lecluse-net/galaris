WITH RECURSIVE readable_documents AS MATERIALIZED (
    SELECT candidate.id, candidate.topic_id, candidate.can_write,
           (source_proof.decision = 2) AS requires_source_check
    FROM (
        -- Ownership, team membership and grants are already combined per (agent_id, share_id).
        SELECT d.id, d.topic_id, NOT d.read_only AND e.can_write AS can_write,
               d.metadata ?| ARRAY['evidence_validator', 'source_evidence'] AS evidence_marked
        FROM public.share_effective_access e
        JOIN public.agents agent ON agent.id = e.agent_id AND agent.deleted_at IS NULL
        JOIN public.share_configs s ON s.id = e.share_id AND s.resource_kind = 'document'
        JOIN public.documents d ON d.share_id = e.share_id
        WHERE e.agent_id = $1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
          AND (d.document_format <> 'process'
               OR EXISTS (SELECT FROM public.agents a WHERE a.id = d.owner_agent_id AND a.deleted_at IS NULL)
               OR EXISTS (SELECT FROM public.users u WHERE u.id = d.owner_user_id AND u.is_active))
    ) candidate
    -- Evaluate provenance once per candidate, after joining the live grants.
    -- Inlining repeats the proof for the filter and the provider flag.
    JOIN LATERAL (SELECT (/* source decision */ 1) AS decision OFFSET 0) source_proof
      ON source_proof.decision > 0
), folders AS (
    SELECT tag.id, tag.parent_id, tag.memory_item_id, d.requires_source_check
    FROM public.document_tags tag
    JOIN public.document_tag_assignments assignment ON assignment.tag_id = tag.id
    JOIN readable_documents d ON d.id = assignment.document_id
    WHERE tag.deleted_at IS NULL
    UNION
    SELECT parent.id, parent.parent_id, parent.memory_item_id, f.requires_source_check
    FROM public.document_tags parent
    JOIN folders f ON f.parent_id = parent.id
    WHERE parent.deleted_at IS NULL
)
SELECT id, 'document'::text AS node_kind, can_write, topic_id, requires_source_check
FROM readable_documents
UNION ALL
SELECT a.memory_item_id, 'attachment', false, NULL::uuid, bool_and(d.requires_source_check)
FROM public.document_attachments a JOIN readable_documents d ON d.id = a.document_id
LEFT JOIN public.files f ON f.id = a.id
LEFT JOIN public.file_agent_access rights ON rights.agent_id = $1 AND rights.file_id = a.id
WHERE a.active AND a.memory_item_id IS NOT NULL
  AND (f.id IS NULL OR rights.in_document)
GROUP BY a.memory_item_id
UNION ALL
SELECT memory_item_id, 'folder', false, NULL::uuid, bool_and(requires_source_check)
FROM folders WHERE memory_item_id IS NOT NULL
GROUP BY memory_item_id
