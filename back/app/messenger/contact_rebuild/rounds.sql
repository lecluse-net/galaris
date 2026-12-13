WITH latest AS (
    SELECT DISTINCT ON (r.id) r.id, item.id AS contact
    FROM public.conversation_rounds r
    JOIN public.messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
    JOIN public.connections c ON c.id=room.connection_id AND c.agent_id=$1
    JOIN public.conversation_round_messages part ON part.round_id=r.id AND part.role='input'
    JOIN public.messenger_messages m ON m.id=part.message_id AND m.deleted_at IS NULL
    JOIN public.memory_items item ON item.id=m.contact_memory_item_id AND item.owner_agent_id=$1
        AND item.deleted_at IS NULL AND item.managed_source_kind='messenger_contact'
    WHERE r.contact_memory_item_id IS NULL
    ORDER BY r.id,m.created_at DESC,m.id DESC
)
UPDATE public.conversation_rounds r SET contact_memory_item_id=latest.contact
FROM latest WHERE r.id=latest.id AND r.contact_memory_item_id IS NULL
