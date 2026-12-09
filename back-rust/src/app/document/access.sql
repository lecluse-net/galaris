WITH document AS (
    SELECT d.id, d.revision, d.document_format, d.owner_user_id, d.owner_agent_id,
           d.share_id, d.read_only, s.global_access, s.group_access,
           d.document_format = 'process'
             AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id = d.owner_agent_id AND a.deleted_at IS NULL)
             AND NOT EXISTS (SELECT FROM public.users u WHERE u.id = d.owner_user_id AND u.is_active) AS orphan_process
    FROM public.documents d
    JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
    WHERE d.id = $1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
), teams AS (
    SELECT t.id, greatest(
        CASE WHEN g.id IS NOT NULL THEN CASE WHEN g.can_write THEN 2 ELSE 1 END ELSE 0 END,
        CASE WHEN d.group_access > 0 AND (
            EXISTS (SELECT FROM public.team_users u WHERE u.team_id = t.id AND u.user_id = d.owner_user_id)
            OR EXISTS (SELECT FROM public.agent_teams a WHERE a.team_id = t.id AND a.agent_id = d.owner_agent_id)
        ) THEN d.group_access ELSE 0 END
    ) AS level
    FROM document d CROSS JOIN public.agent_groups t
    LEFT JOIN public.share_grants g ON g.share_id = d.share_id AND g.team_id = t.id
    WHERE t.deleted_at IS NULL AND (g.id IS NOT NULL OR d.group_access > 0)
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
         WHEN d.owner_user_id = p.user_id OR d.owner_agent_id = p.agent_id THEN 2
         ELSE greatest(d.global_access, (
             SELECT max(CASE WHEN g.can_write THEN 2 ELSE 1 END) FROM public.share_grants g
             WHERE g.share_id = d.share_id AND (
                 g.user_id = p.user_id OR g.agent_id = p.agent_id
             )
         ), (
             SELECT max(t.level) FROM teams t WHERE
               EXISTS (SELECT FROM public.team_users u WHERE u.team_id = t.id AND u.user_id = p.user_id)
               OR EXISTS (SELECT FROM public.agent_teams a WHERE a.team_id = t.id AND a.agent_id = p.agent_id)
         )) END AS level
    FROM document d CROSS JOIN candidates p
), access AS (
    SELECT d.*, permission.agent_id, COALESCE(permission.level > 0, false) AS allowed,
           COALESCE(NOT d.read_only AND permission.level = 2, false) AS can_write
    FROM document d LEFT JOIN LATERAL (
        SELECT p.agent_id,p.level FROM permissions p WHERE p.level > 0 ORDER BY p.agent_id NULLS FIRST LIMIT 1
    ) permission ON true
)
