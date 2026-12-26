LEFT JOIN LATERAL (
    SELECT coalesce(nullif(lower(btrim(concat_ws(' ', a.first_name, a.last_name))), ''), lower(a.code)) AS name
    FROM public.agents a WHERE a.id = s.owner_agent_id AND a.deleted_at IS NULL
) owner ON true
