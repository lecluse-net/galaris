WITH outputs AS (
    SELECT DISTINCT ON (part.message_id) part.message_id, item.id AS contact
    FROM public.conversation_rounds r
    JOIN public.conversation_round_messages part ON part.round_id=r.id AND part.role='output'
    JOIN public.memory_items item ON item.id=r.contact_memory_item_id AND item.owner_agent_id=$1
        AND item.deleted_at IS NULL AND item.managed_source_kind='messenger_contact'
    ORDER BY part.message_id,r.created_at,r.id
)
UPDATE public.messenger_messages m SET contact_memory_item_id=o.contact
FROM outputs o, public.connections c
WHERE m.id=o.message_id AND m.connection_id=c.id AND c.agent_id=$1
  AND m.deleted_at IS NULL AND m.contact_memory_item_id IS NULL
