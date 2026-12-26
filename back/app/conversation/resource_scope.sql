FROM public.conversation_rounds r JOIN public.messenger_rooms m ON m.id=r.room_id
JOIN public.connections c ON c.id=m.connection_id JOIN public.agents a ON c.agent_id=a.id
WHERE ($1::int[] IS NULL OR a.id=ANY($1)) AND a.deleted_at IS NULL AND m.deleted_at IS NULL
  AND (r.voice_session_id IS NOT NULL)=$2
  AND (r.voice_session_id IS NULL OR EXISTS (SELECT FROM public.voice_sessions s
       WHERE s.id=r.voice_session_id AND s.messenger_room_id=m.id AND s.deleted_at IS NULL FOR SHARE))
