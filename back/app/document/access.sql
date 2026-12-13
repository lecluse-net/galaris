WITH document AS (
    SELECT d.id, d.revision, d.document_format, d.owner_user_id, d.owner_agent_id,
           d.share_id, d.read_only, s.global_access, s.group_access,
           d.document_format = 'process'
             AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id = d.owner_agent_id AND a.deleted_at IS NULL)
             AND NOT EXISTS (SELECT FROM public.users u WHERE u.id = d.owner_user_id AND u.is_active) AS orphan_process
    FROM public.documents d
    JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
    WHERE d.id = $1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
), candidates AS (
    SELECT NULL::integer AS agent_id, $2::integer AS user_id, $4::boolean AS orphan_admin
    WHERE $3::integer IS NULL
    UNION ALL
    SELECT a.id, NULL::integer, false FROM public.agents a
    WHERE a.deleted_at IS NULL AND ($5 OR a.user_id = $2) AND (
        a.id = $3 OR ($3::integer IS NULL AND $6)
    )
), permissions AS (
    SELECT p.agent_id, CASE WHEN d.orphan_process THEN (CASE WHEN p.orphan_admin THEN 2 ELSE 0 END)
         WHEN e.can_write THEN 2 WHEN e.id IS NOT NULL THEN 1 ELSE 0 END AS level
    FROM document d CROSS JOIN candidates p
    LEFT JOIN public.share_effective_access e ON e.share_id=d.share_id
        AND (e.agent_id=p.agent_id OR e.user_id=p.user_id)
), access AS (
    SELECT d.*, permission.agent_id, COALESCE(permission.level > 0, false) AS allowed,
           COALESCE(NOT d.read_only AND permission.level = 2, false) AS can_write
    FROM document d LEFT JOIN LATERAL (
        SELECT p.agent_id,p.level FROM permissions p WHERE p.level > 0 ORDER BY p.agent_id NULLS FIRST LIMIT 1
    ) permission ON true
)
