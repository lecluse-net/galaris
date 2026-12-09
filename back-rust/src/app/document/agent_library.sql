WITH candidates_for_read AS (
    SELECT d.id,d.document_format,d.owner_agent_id,d.owner_user_id,d.share_id,
           d.read_only,s.global_access,s.group_access,false AS orphan_process,d.keywords
    FROM public.documents d
    JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
    WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL
      AND d.owner_agent_id IS NOT NULL
      AND d.document_format NOT IN ('dataset','process')
      AND (d.valid_from IS NULL OR d.valid_from <= $1)
      AND (d.valid_until IS NULL OR d.valid_until > $1)
), visible_documents AS MATERIALIZED (
    -- The global Agent manager has the historical catalogue scope, even for
    -- Agent-owned documents whose owner is archived. This is not a content grant.
    SELECT owner_agent_id,keywords FROM candidates_for_read WHERE $5
    UNION ALL
    SELECT candidate.owner_agent_id,candidate.keywords
    FROM candidates_for_read candidate
    JOIN LATERAL (/* live document ACL */) acl ON acl.allowed
    WHERE NOT $5
), counts AS (
    SELECT owner_agent_id,count(*) AS document_count,
           count(*) FILTER (WHERE jsonb_array_length(keywords)=0) AS without_keywords_count
    FROM visible_documents GROUP BY owner_agent_id
), vocabulary AS (
    SELECT d.owner_agent_id,array_agg(DISTINCT keyword) AS keywords
    FROM visible_documents d CROSS JOIN LATERAL jsonb_array_elements_text(d.keywords) AS word(keyword)
    GROUP BY d.owner_agent_id
)
SELECT c.owner_agent_id AS id,
       COALESCE(NULLIF(btrim(concat(a.first_name,' ',a.last_name)),''),a.code,'') AS title,
       a.avatar IS NOT NULL AS has_avatar,
       COALESCE(v.keywords,ARRAY[]::text[]) AS keywords,
       c.document_count,c.without_keywords_count
FROM counts c
LEFT JOIN public.agents a ON a.id=c.owner_agent_id AND a.deleted_at IS NULL
LEFT JOIN vocabulary v ON v.owner_agent_id=c.owner_agent_id
