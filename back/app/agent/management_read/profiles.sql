, page AS (
    SELECT a.id, a.user_id, a.title_id, a.code, a.first_name, a.last_name,
           a.personality, a.job_description, a.job_title, a.updated_at,
           a.avatar IS NOT NULL AS has_avatar,
           a.user_id = $1 AS is_owner,
           ($2::boolean OR a.user_id = $1) AS managed,
           a.agent_driver, a.work_harness_id, a.profile_id, a.fallback_profile_id,
           a.voice, a.memory_item_id
    FROM public.agents a
    WHERE a.deleted_at IS NULL
      AND (NOT $3::boolean OR a.id IN (SELECT id FROM contacts))
      AND ($4::text IS NULL OR a.agent_driver = $4)
      AND ($5::integer IS NULL OR a.id = $5)
      AND (NOT $6::boolean OR a.user_id = $1)
    ORDER BY lower(a.first_name) COLLATE "und-x-icu",
             lower(a.last_name) COLLATE "und-x-icu", a.id
    LIMIT $7 OFFSET $8
)
SELECT jsonb_build_object(
    'id', a.id, 'agent_id', a.id, 'code', a.code,
    'resource_uri', 'galaris://agent/' || a.id,
    'avatar_uri', CASE WHEN a.has_avatar THEN 'galaris://agent/' || a.id || '/avatar' END,
    'title_id', a.title_id,
    'title', CASE WHEN title.id IS NOT NULL THEN jsonb_build_object(
        'id', title.id, 'label', title.label, 'gender', title.gender, 'agent_id', NULL
    ) END,
    'first_name', a.first_name, 'last_name', a.last_name,
    'personality', a.personality, 'job_description', a.job_description, 'job_title', a.job_title,
    'content_profile', 'rich-text', 'content_profile_version', 1,
    'has_avatar', a.has_avatar, 'updated_at',
    to_char(a.updated_at AT TIME ZONE 'UTC', CASE WHEN date_trunc('second', a.updated_at) = a.updated_at
        THEN 'YYYY-MM-DD"T"HH24:MI:SS"Z"' ELSE 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"' END),
    'is_owner', a.is_owner,
    'team_ids', ARRAY(
        SELECT member.team_id FROM public.agent_teams member
        JOIN public.agent_groups team ON team.id = member.team_id AND team.deleted_at IS NULL
        WHERE member.agent_id = a.id ORDER BY member.team_id
    )
) || CASE WHEN a.managed THEN jsonb_build_object(
    'user_id', a.user_id,
    'user', jsonb_build_object('id', manager.id, 'email', manager.email,
                               'display_name', manager.display_name, 'is_current_user', false,
                               'agent_id', NULL),
    'agent_driver', a.agent_driver, 'work_harness_id', a.work_harness_id,
    'memory_item_id', a.memory_item_id, 'profile_id', a.profile_id,
    'fallback_profile_id', a.fallback_profile_id, 'voice', NULLIF(a.voice, ''),
    'profile', CASE WHEN profile.id IS NOT NULL THEN jsonb_build_object('id', profile.id, 'label', profile.label) END,
    'fallback_profile', CASE WHEN fallback.id IS NOT NULL THEN jsonb_build_object('id', fallback.id, 'label', fallback.label) END
) ELSE '{}'::jsonb END
FROM page a
LEFT JOIN public.titles title ON title.id = a.title_id
LEFT JOIN public.users manager ON a.managed AND manager.id = a.user_id
LEFT JOIN public.llm_profiles profile ON a.managed AND profile.id = a.profile_id
LEFT JOIN public.llm_profiles fallback ON a.managed AND fallback.id = a.fallback_profile_id
ORDER BY lower(a.first_name) COLLATE "und-x-icu",
         lower(a.last_name) COLLATE "und-x-icu", a.id
