CREATE TEMP TABLE memory_scope_delta ON COMMIT DROP AS
WITH desired AS (
    SELECT DISTINCT ON (s.id,r.item_id) s.id AS scope_id,r.item_id,r.source_kind,r.source_ref
    FROM pg_temp.memory_reconcile_sources r
    JOIN public.memory_topic_contact_scopes s
      USING (owner_agent_id,topic_item_id,contact_item_id)
    ORDER BY s.id,r.item_id,r.source_kind COLLATE "C",r.source_ref COLLATE "C"
), existing AS (
    SELECT m.* FROM public.memory_topic_contact_items m
    JOIN public.memory_topic_contact_scopes s ON s.id=m.scope_id
    WHERE $1::uuid IS NULL OR $1 IN (m.item_id,s.topic_item_id,s.contact_item_id)
)
SELECT e.id,e.created_at,d.scope_id,d.item_id,d.source_kind,d.source_ref
FROM existing e FULL JOIN desired d USING (scope_id,item_id)
WHERE (e.source_kind,e.source_ref) IS DISTINCT FROM (d.source_kind,d.source_ref)
