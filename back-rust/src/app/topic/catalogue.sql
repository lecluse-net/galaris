WITH page AS MATERIALIZED (
    SELECT id, revision, title, description, keywords, memory_item_id, created_at, updated_at
    FROM public.topics
    WHERE deleted_at IS NULL AND ($1::text IS NULL OR title ILIKE $1 OR description ILIKE $1)
    ORDER BY updated_at DESC NULLS LAST, created_at DESC, id
    OFFSET $2 LIMIT $3
), scope AS MATERIALIZED (
    SELECT id, first_name, last_name, code
    FROM public.agents WHERE deleted_at IS NULL AND ($5 OR user_id = $4) AND ($9::int IS NULL OR id=$9)
), attributed AS (
    /* topic attribution */
), usage AS (
    SELECT a.topic_id, count(*) AS llm_calls, sum(a.inference_cost) AS inference_cost
    FROM attributed a JOIN page ON page.id = a.topic_id
    WHERE a.started_at >= ($6::date::timestamp AT TIME ZONE $8)
      AND a.started_at < ($7::date::timestamp AT TIME ZONE $8)
      AND ($5 OR EXISTS (SELECT FROM scope g WHERE g.id = a.agent_id))
    GROUP BY a.topic_id
), activities AS MATERIALIZED (
    SELECT w.topic_id, w.agent_id, w.requester_agent_id, w.contact_memory_item_id
    FROM page JOIN public.work w ON w.topic_id = page.id AND w.deleted_at IS NULL
    UNION ALL
    SELECT r.topic_id, c.agent_id, NULL, r.contact_memory_item_id
    FROM page JOIN public.conversation_rounds r ON r.topic_id = page.id
    JOIN public.messenger_rooms room ON room.id = r.room_id AND room.deleted_at IS NULL
    JOIN public.connections c ON c.id = room.connection_id
    UNION ALL
    SELECT m.topic_id, c.agent_id, NULL, m.contact_memory_item_id
    FROM page JOIN public.messenger_messages m ON m.topic_id = page.id AND m.deleted_at IS NULL
    JOIN public.connections c ON c.id = m.connection_id
), agents AS MATERIALIZED (
    SELECT topic_id, g.id, g.first_name, g.last_name,
           coalesce(nullif(btrim(concat_ws(' ', g.first_name, g.last_name)), ''), g.code) AS name
    FROM (SELECT topic_id, agent_id FROM activities
          UNION
          SELECT topic_id, requester_agent_id FROM activities) AS related
    JOIN scope g ON g.id = related.agent_id
), teams AS (
    SELECT DISTINCT agents.topic_id, team.id, team.name, team."order"
    FROM agents
    JOIN public.agent_teams member ON member.agent_id = agents.id
    JOIN public.agent_groups team ON team.id = member.team_id AND team.deleted_at IS NULL
), contacts AS (
    SELECT DISTINCT a.topic_id, m.id, m.title,
        coalesce(nullif(btrim(m.metadata->>'display_name'), ''),
                 nullif(btrim(m.metadata->>'user_id'), ''), m.title) AS display_name,
        coalesce(btrim(m.metadata->>'user_id'), '') AS user_id
    FROM activities a JOIN public.memory_items m ON m.id = a.contact_memory_item_id
    WHERE m.deleted_at IS NULL AND m.managed_source_kind = 'messenger_contact'
      AND ($5 OR EXISTS (SELECT FROM scope g WHERE g.id = a.agent_id))
)
SELECT page.*, coalesce(usage.llm_calls, 0) AS llm_calls,
       coalesce(usage.inference_cost, 0) AS inference_cost,
       coalesce((SELECT jsonb_agg(jsonb_build_object('id', a.id, 'name', a.name)
                      ORDER BY a.first_name, a.last_name, a.id) FROM agents a WHERE a.topic_id = page.id), '[]'::jsonb) AS agents,
       coalesce((SELECT jsonb_agg(jsonb_build_object('id', t.id, 'name', t.name)
                      ORDER BY t."order", t.name, t.id) FROM teams t WHERE t.topic_id = page.id), '[]'::jsonb) AS teams,
       coalesce((SELECT jsonb_agg(jsonb_build_object('id', c.id, 'display_name', c.display_name, 'user_id', c.user_id)
                      ORDER BY c.title, c.id) FROM contacts c WHERE c.topic_id = page.id), '[]'::jsonb) AS users
FROM page LEFT JOIN usage ON usage.topic_id = page.id
ORDER BY page.updated_at DESC NULLS LAST, page.created_at DESC, page.id
