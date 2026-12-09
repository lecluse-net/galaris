, authorized_data AS (
    SELECT a.id, a.global_access, a.group_access,
           NOT a.read_only AND COALESCE(acl.level >= 2, false) AS can_write,
           ($7 OR COALESCE(a.owner_user_id = $2, false) OR
             EXISTS(SELECT FROM candidates WHERE agent_id = a.owner_agent_id)) AS can_manage
    FROM document a
    JOIN public.documents d ON d.id = a.id
    CROSS JOIN LATERAL (SELECT max(p.level) AS level FROM permissions p) acl
    WHERE a.document_format = 'data' AND d.content IS NOT NULL AND acl.level > 0
)
