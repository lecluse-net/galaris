UPDATE public.work w SET contact_memory_item_id=item.id
FROM public.conversation_work_links l
JOIN public.conversation_rounds r ON r.id=l.round_id
JOIN public.memory_items item ON item.id=r.contact_memory_item_id AND item.owner_agent_id=$1
    AND item.deleted_at IS NULL AND item.managed_source_kind='messenger_contact'
WHERE l.work_id=w.id AND w.agent_id=$1 AND w.deleted_at IS NULL AND w.contact_memory_item_id IS NULL
