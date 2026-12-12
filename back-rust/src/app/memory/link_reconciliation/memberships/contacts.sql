-- An item can have just one contact. Conflicting evidence disqualifies that
-- ownership without invalidating the individual Topic/contact observations.
WITH candidates AS (
    SELECT DISTINCT ON (item_id) item_id,owner_agent_id,contact_item_id,source_kind,source_ref,
           bool_or(contact_item_id <> first_contact) OVER (PARTITION BY item_id) AS ambiguous
    FROM (
        SELECT *,first_value(contact_item_id) OVER (PARTITION BY item_id) AS first_contact
        FROM pg_temp.memory_reconcile_sources
        WHERE contact_item_id IS NOT NULL
    ) s
    ORDER BY item_id,source_kind COLLATE "C",source_ref COLLATE "C"
), changes AS (
    MERGE INTO public.memory_contact_items c
    USING (SELECT * FROM candidates WHERE NOT ambiguous) s ON s.item_id=c.item_id
    WHEN MATCHED AND (c.owner_agent_id,c.contact_item_id,c.source_kind,c.source_ref)
        IS DISTINCT FROM (s.owner_agent_id,s.contact_item_id,s.source_kind,s.source_ref)
        THEN UPDATE SET owner_agent_id=s.owner_agent_id,contact_item_id=s.contact_item_id,
                        source_kind=s.source_kind,source_ref=s.source_ref
    WHEN NOT MATCHED BY TARGET THEN
        INSERT (id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
        VALUES (gen_random_uuid(),s.owner_agent_id,s.contact_item_id,s.item_id,s.source_kind,s.source_ref)
    WHEN NOT MATCHED BY SOURCE AND ($1::uuid IS NULL OR $1 IN (c.item_id,c.contact_item_id))
        THEN DELETE
    RETURNING merge_action() AS action
)
SELECT (SELECT count(*) FROM candidates WHERE ambiguous),
       count(*) FILTER (WHERE action='INSERT'),
       count(*) FILTER (WHERE action='UPDATE'),
       count(*) FILTER (WHERE action='DELETE')
FROM changes
