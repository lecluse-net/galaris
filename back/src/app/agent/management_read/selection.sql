SELECT a.id, a.id AS agent_id, btrim(a.first_name || ' ' || a.last_name) AS label,
       a.avatar IS NOT NULL AS has_avatar,
       CASE WHEN $3::boolean THEN a.updated_at END AS updated_at,
       CASE WHEN $4::boolean THEN a.agent_driver END AS driver,
       COALESCE((
           SELECT jsonb_agg(
               jsonb_build_object('id', team.id, 'name', team.name, 'order', team."order")
               ORDER BY team."order", team.id
           )
           FROM public.agent_teams member
           JOIN public.agent_groups team ON team.id = member.team_id AND team.deleted_at IS NULL
           WHERE member.agent_id = a.id
       ), '[]'::jsonb) AS teams
FROM public.agents a
WHERE a.deleted_at IS NULL
  AND ($1::integer[] IS NULL OR a.id = ANY($1))
  AND ($2::integer IS NULL OR a.user_id = $2)
ORDER BY lower(a.first_name) COLLATE "und-x-icu",
         lower(a.last_name) COLLATE "und-x-icu", a.id
