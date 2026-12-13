WITH readable AS MATERIALIZED (
    SELECT candidate.id, candidate.title, candidate.owner_user_id, candidate.owner_agent_id, candidate.keywords
    FROM (
        SELECT d.id, d.document_format, d.title, d.owner_user_id, d.owner_agent_id, d.keywords,
               d.share_id, d.read_only, s.global_access, s.group_access, false AS orphan_process
        FROM public.documents d
        JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
        WHERE d.document_format = 'data' AND d.deleted_at IS NULL AND s.deleted_at IS NULL
          AND d.content IS NOT NULL AND ($1::uuid IS NULL OR d.id = $1)
    ) candidate
    JOIN LATERAL (/* live document ACL */) acl ON acl.allowed
)
