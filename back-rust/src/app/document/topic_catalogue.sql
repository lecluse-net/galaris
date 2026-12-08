WITH topic_refs AS MATERIALIZED (
    SELECT t.id, t.memory_item_id FROM public.topics t
    WHERE t.deleted_at IS NULL AND ($1::uuid[] IS NULL OR t.id = ANY($1))
), document_refs AS (
    SELECT t.id AS topic_id, d.id
    FROM topic_refs t JOIN public.documents d ON d.topic_id = t.id
    WHERE d.deleted_at IS NULL
      AND (NOT $8 OR (d.document_format NOT IN ('data','dataset','process')
           AND (d.valid_from IS NULL OR d.valid_from <= now())
           AND (d.valid_until IS NULL OR d.valid_until > now())))
    UNION
    SELECT t.id, d.id
    FROM topic_refs t JOIN public.memory_links link ON link.source_item_id = t.memory_item_id
    JOIN public.memory_items memory ON memory.id = link.target_item_id
    JOIN public.documents d ON d.id = memory.id
    WHERE $7 AND link.relation_type = 'topic_contains' AND link.deleted_at IS NULL
      AND memory.node_kind = 'document' AND memory.deleted_at IS NULL AND d.deleted_at IS NULL
), candidates_for_read AS (
    SELECT r.topic_id, d.id, d.title, d.filename, d.keywords, d.document_format,
           d.owner_user_id, d.owner_agent_id, d.share_id, d.read_only, s.global_access, s.group_access,
           d.document_format = 'process'
             AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id = d.owner_agent_id AND a.deleted_at IS NULL)
             AND NOT EXISTS (SELECT FROM public.users u WHERE u.id = d.owner_user_id AND u.is_active) AS orphan_process
    FROM document_refs r JOIN public.documents d ON d.id = r.id
    JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document' AND s.deleted_at IS NULL
    UNION ALL
    SELECT t.id, d.id, d.title, NULL, d.keywords, 'data',
           d.owner_user_id, d.owner_agent_id, d.share_id, d.read_only, d.global_access, s.group_access, false
    FROM topic_refs t JOIN public.datasets d ON d.topic_id = t.id
    JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'dataset' AND s.deleted_at IS NULL
    WHERE NOT $8 AND d.deleted_at IS NULL AND NOT EXISTS (SELECT FROM public.documents canonical WHERE canonical.id = d.id)
)
SELECT candidate.topic_id, candidate.id, candidate.title, candidate.filename, candidate.keywords,
       candidate.document_format IN ('data','dataset') AS data
FROM candidates_for_read candidate
JOIN LATERAL (/* live document ACL */) acl ON acl.allowed
ORDER BY candidate.topic_id, candidate.title, candidate.id
