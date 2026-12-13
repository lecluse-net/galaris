WITH process_items AS MATERIALIZED (
    SELECT id,split_part(managed_source_ref,':',1) AS kind,
           substr(managed_source_ref,strpos(managed_source_ref,':')+1) AS ref
    FROM public.memory_items
    WHERE source_managed AND deleted_at IS NULL
      AND managed_source_kind IN ('process_definition','process_run')
), definitions AS (
    SELECT DISTINCT ON (identity) identity,id FROM (
        SELECT id,CASE WHEN pg_input_is_valid(ref,'integer') THEN ref::integer END AS identity
        FROM process_items WHERE kind='process_definition'
    ) d ORDER BY identity,id
), runs AS (
    SELECT DISTINCT ON (identity) identity,id FROM (
        SELECT id,CASE WHEN pg_input_is_valid(ref,'uuid') THEN ref::uuid END AS identity
        FROM process_items WHERE kind='process_run'
    ) r ORDER BY identity,id
)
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
UNION ALL
SELECT r.id,d.id,'result_of','process.result_membership',1.0::float8,false,
       '{"managed_projection":true}'::jsonb
FROM public.process_runs p JOIN runs r ON r.identity=p.id JOIN definitions d ON d.identity=p.process_id
WHERE p.status='success' AND p.deleted_at IS NULL
  AND ($3::uuid IS NULL OR $3 IN (r.id,d.id))
