WITH nodes AS (
    SELECT d.id, false AS tag, d.share_id, d.owner_agent_id, d.owner_user_id,
           a.user_id AS agent_manager, d.visibility,
           NOT d.read_only AND d.document_format IN ('text','html','data') AS shareable
    FROM public.documents d
    LEFT JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
    WHERE d.id=ANY($1) AND (d.document_format IN ('text','html','data') OR d.id=ANY($3))
      AND d.deleted_at IS NULL
    UNION ALL
    SELECT t.id, true, t.share_id, NULL, t.user_id, NULL, NULL, true
    FROM public.document_tags t WHERE t.id=ANY($2) AND t.deleted_at IS NULL
)
SELECT n.*, c.global_access, c.group_access,
       COALESCE(i.global_access,c.global_access) AS own_global,
       COALESCE(i.group_access,c.group_access) AS own_group,
       i.share_id IS NOT NULL AS has_intent, grants.value AS current_grants,
       COALESCE(i.grants, grants.value) AS recorded_grants,
       CASE WHEN n.owner_user_id IS NOT NULL THEN ARRAY(
         SELECT team_id FROM public.team_users WHERE user_id=n.owner_user_id
       ) ELSE ARRAY(SELECT team_id FROM public.agent_teams WHERE agent_id=n.owner_agent_id)
       END AS owner_teams
FROM nodes n JOIN public.share_configs c ON c.id=n.share_id
LEFT JOIN public.document_sharing_intents i ON i.share_id=n.share_id
CROSS JOIN LATERAL (
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
        'kind', CASE WHEN g.agent_id IS NOT NULL THEN 'agent'
                     WHEN g.user_id IS NOT NULL THEN 'user' ELSE 'team' END,
        'id', COALESCE(g.agent_id,g.user_id,g.team_id),
        'can_write', g.can_write)), '[]'::jsonb) AS value
    FROM public.share_grants g WHERE g.share_id=n.share_id
) grants
WHERE c.resource_kind='document' AND c.deleted_at IS NULL
