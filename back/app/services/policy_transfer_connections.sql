INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
SELECT DISTINCT $2::integer, origin.agent_id, false, 0
FROM public.connections origin
JOIN public.connection_function_state p ON p.connection_id = origin.id
WHERE origin.service_id = $1 AND p.capability_kind = 'tool' AND p.function_name = ANY($3::text[])
  AND NOT EXISTS (
    SELECT 1 FROM public.connections recipient
    WHERE recipient.service_id = $2 AND recipient.agent_id = origin.agent_id AND recipient.singleton_key = 0
  )
ORDER BY 2
ON CONFLICT (service_id, agent_id, singleton_key) DO NOTHING
