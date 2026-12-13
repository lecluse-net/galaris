-- A source is unique per item even across scopes. Release all moved sources
-- first, including swaps, keeping membership identity when the scope survives.
DELETE FROM public.memory_topic_contact_items m
USING pg_temp.memory_scope_delta d WHERE d.id=m.id;

INSERT INTO public.memory_topic_contact_items (id,created_at,scope_id,item_id,source_kind,source_ref)
SELECT coalesce(id,gen_random_uuid()),coalesce(created_at,now()),scope_id,item_id,source_kind,source_ref
FROM pg_temp.memory_scope_delta WHERE scope_id IS NOT NULL;

DROP TABLE pg_temp.memory_scope_delta;

DELETE FROM public.memory_topic_contact_scopes s
WHERE NOT EXISTS (SELECT FROM public.memory_topic_contact_items m WHERE m.scope_id=s.id);
