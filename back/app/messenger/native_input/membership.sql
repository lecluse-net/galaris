FROM public.messenger_rooms r
JOIN public.connections c ON c.id = r.connection_id AND (NOT $3 OR c.active)
JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
JOIN public.messenger_room_users h ON h.room_id = r.id AND h.role = 'owner'
JOIN public.messenger_users human ON human.id = h.user_id AND human.service_id = s.id
     AND human.galaris_user_id = $2 AND human.external_id = 'user:' || $2::integer::text
     AND NOT human.is_ai AND human.deleted_at IS NULL
JOIN public.messenger_users agent ON agent.service_id = s.id AND agent.agent_id = c.agent_id
     AND agent.external_id = 'agent:' || c.agent_id::text AND agent.is_ai AND agent.deleted_at IS NULL
JOIN public.messenger_room_users a ON a.room_id = r.id AND a.user_id = agent.id
WHERE r.id = ANY($1::uuid[]) AND r.kind = 'direct' AND r.conversation_type = 'text' AND r.deleted_at IS NULL
  AND NOT EXISTS (SELECT FROM public.messenger_room_users other
                  WHERE other.room_id = r.id AND other.user_id NOT IN (h.user_id, a.user_id))
