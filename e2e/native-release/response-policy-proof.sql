-- Confirm the refused request did not write business state and that public
-- policy changes disabled every Chat tool declared for this Agent.
BEGIN READ ONLY;

SELECT agent.id AS agent_id FROM public.agents AS agent
  JOIN public.users AS owner ON owner.id = agent.user_id
  WHERE agent.code = 'first-native-text-agent' AND owner.email = 'first-install@example.com'
    AND NOT EXISTS (SELECT FROM public.llm_calls)
    AND NOT EXISTS (SELECT FROM public.messenger_messages)
    AND NOT EXISTS (SELECT FROM public.conversation_rounds)
    AND EXISTS (SELECT FROM public.agent_skills AS assignment JOIN public.skills AS skill ON skill.id = assignment.skill_id
                 WHERE assignment.agent_id = agent.id AND skill.code = 'galaris' AND skill.global_enabled AND NOT assignment.active)
\gset

WITH declared AS (
  SELECT connection.id AS connection_id, service.id AS service_id, service.code, tool.name
    FROM public.connections AS connection JOIN public.services AS service ON service.id = connection.service_id
    CROSS JOIN LATERAL (
      SELECT jsonb_array_elements_text(coalesce(:'catalogue'::jsonb -> service.code, '[]'::jsonb)) AS name
      UNION
      SELECT jsonb_array_elements_text(coalesce(service.conversation_tools -> 'native', '[]'::jsonb))
    ) AS tool
    WHERE connection.agent_id = :'agent_id' AND connection.active
), policies AS (
  SELECT declared.code, declared.name,
    coalesce(local.state, CASE local.enabled WHEN false THEN 'disabled' WHEN true THEN 'enabled' END,
      global.state, CASE global.enabled WHEN false THEN 'disabled' WHEN true THEN 'enabled' END, 'enabled') AS state
  FROM declared
  LEFT JOIN public.connection_function_state AS local ON local.connection_id = declared.connection_id
    AND local.capability_kind = 'tool' AND local.function_name = declared.name
  LEFT JOIN public.service_function_state AS global ON global.service_id = declared.service_id
    AND global.capability_kind = 'tool' AND global.function_name = declared.name
)
SELECT count(*), count(*) FILTER (WHERE state <> 'disabled'),
  coalesce(string_agg(code || ':' || name, ',' ORDER BY code, name) FILTER (WHERE state <> 'disabled'), '')
FROM policies;

COMMIT;
