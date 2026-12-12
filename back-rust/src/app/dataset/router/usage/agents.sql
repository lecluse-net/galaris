WITH matches AS MATERIALIZED (
    SELECT a.id, COALESCE(NULLIF(trim(a.first_name || ' ' || a.last_name),''),a.code) AS label,
           max(c.created_at) AS used
    FROM public.agents a JOIN public.llm_calls c ON c.agent_id=a.id AND c.deleted_at IS NULL
    WHERE a.deleted_at IS NULL AND (a.user_id=$2 OR $3)
      AND EXISTS (SELECT FROM unnest($1::text[]) u(uri) WHERE strpos(c.tool_calls::text,u.uri)>0)
    GROUP BY a.id
), page AS (
    SELECT * FROM matches ORDER BY used DESC, id LIMIT $4 OFFSET $5
)
SELECT (SELECT count(*) FROM matches), COALESCE(jsonb_agg(jsonb_build_object(
    'id','agent:' || id,'label',label,'relation','agent_trace','url','/agent/' || id,
    'last_used_at',replace(to_char(used AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US+00:00'),
                           '.000000+00:00','+00:00'))
    ORDER BY used DESC,id),'[]'::jsonb) FROM page
