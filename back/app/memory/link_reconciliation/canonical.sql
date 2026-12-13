SELECT DISTINCT topic_item_id,item_id,'topic_contains','memory.topic_membership',1.0::float8,false,
       '{"managed_projection":true,"projection_kind":"topic"}'::jsonb
FROM pg_temp.memory_reconcile_sources WHERE topic_item_id IS NOT NULL
UNION ALL
SELECT DISTINCT contact_item_id,item_id,'contact_contains','memory.contact_membership',1.0::float8,false,
       '{"managed_projection":true,"projection_kind":"contact"}'::jsonb
FROM pg_temp.memory_reconcile_sources WHERE contact_item_id IS NOT NULL
UNION ALL
SELECT c.memory_item_id,g.memory_item_id,'cycle_of','goal.cycle_membership',1.0::float8,false,
       '{"managed_projection":true}'::jsonb
FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
WHERE c.memory_item_id IS NOT NULL AND g.memory_item_id IS NOT NULL AND g.deleted_at IS NULL
  AND ($3::uuid IS NULL OR $3 IN (c.memory_item_id,g.memory_item_id))
