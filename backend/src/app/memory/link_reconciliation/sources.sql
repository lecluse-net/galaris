-- Python requests historized Work, Round and Topic rows for these joins.
-- The unique memory source key fixes one source scope per row.
CREATE TEMP TABLE memory_reconcile_sources ON COMMIT DROP AS
SELECT * FROM (
SELECT m.id AS item_id,m.owner_agent_id,s.source_kind,s.source_ref,
       t.memory_item_id AS topic_item_id,w.contact_memory_item_id AS contact_item_id,
       (t.memory_item_id IS NULL OR
        (w.messenger_connection_id IS NOT NULL AND NOT w.ai AND w.contact_memory_item_id IS NULL)) AS incomplete
FROM public.memory_sources s
JOIN public.memory_items m ON m.id=s.item_id
JOIN public.work w ON w.id=s.work_id
LEFT JOIN public.topics t ON t.id=w.topic_id
WHERE s.source_kind IN ('work','work_outcome') AND NOT m.source_managed AND m.owner_agent_id IS NOT NULL
UNION ALL
SELECT m.id,m.owner_agent_id,s.source_kind,s.source_ref,
       t.memory_item_id,r.contact_memory_item_id,
       (t.memory_item_id IS NULL OR r.contact_memory_item_id IS NULL)
FROM public.memory_sources s
JOIN public.memory_items m ON m.id=s.item_id
JOIN public.conversation_rounds r ON r.id=s.conversation_round_id
LEFT JOIN public.topics t ON t.id=r.topic_id
WHERE s.source_kind='conversation_round' AND NOT m.source_managed AND m.owner_agent_id IS NOT NULL
) scopes WHERE $1::uuid IS NULL OR $1 IN (item_id,topic_item_id,contact_item_id)
