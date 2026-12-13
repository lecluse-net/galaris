WITH targets AS (
    SELECT f.primary_item_id, f.related_item_id
    FROM public.memory_findings f
    JOIN public.memory_items primary_item ON primary_item.id = f.primary_item_id
    LEFT JOIN public.memory_items related_item ON related_item.id = f.related_item_id
    WHERE primary_item.owner_agent_id = $1 AND primary_item.deleted_at IS NULL
      AND (f.related_item_id IS NULL OR related_item.owner_agent_id = $1)
      AND f.status IN ('pending', 'obsolete')
)
SELECT item.id
FROM public.memory_items item
WHERE item.owner_agent_id = $1 AND item.id IN (
    SELECT primary_item_id FROM targets UNION SELECT related_item_id FROM targets
)
ORDER BY item.id
FOR SHARE OF item
