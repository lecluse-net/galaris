WITH owner AS (
    SELECT agent_id FROM public.work WHERE $1='work' AND id=$2 AND deleted_at IS NULL
    UNION ALL
    SELECT c.agent_id FROM public.messenger_messages m JOIN public.connections c ON c.id=m.connection_id
        WHERE $1='message' AND m.id=$2 AND m.deleted_at IS NULL
    UNION ALL
    SELECT c.agent_id FROM public.conversation_rounds r JOIN public.messenger_rooms m ON m.id=r.room_id
        JOIN public.connections c ON c.id=m.connection_id
        WHERE $1='conversation_round' AND r.id=$2 AND m.deleted_at IS NULL
    UNION ALL
    SELECT c.agent_id FROM public.voice_sessions s JOIN public.messenger_rooms m ON m.id=s.messenger_room_id
        JOIN public.connections c ON c.id=m.connection_id
        WHERE $1='voice_session' AND s.id=$2 AND m.deleted_at IS NULL AND s.deleted_at IS NULL
)
SELECT EXISTS(SELECT FROM owner WHERE agent_id IS NOT NULL AND ($4 OR EXISTS(
    SELECT FROM public.agents a WHERE a.id=owner.agent_id AND a.user_id=$3 AND a.deleted_at IS NULL
)))
