-- Generated projections do not prove that the historical store has bytes.
WITH pointers AS (
    SELECT resource_ref::text AS locator FROM galaris_memory_runtime.storage_cleanup
      WHERE kind='legacy_memory_forget' AND status IN ('pending','running')
    UNION
    SELECT resource_id FROM public.memory_items
      WHERE NOT source_managed AND deleted_at IS NULL AND provider_code='native' AND content IS NULL
    UNION
    SELECT r.resource_id FROM public.memory_revisions r
      JOIN public.memory_items m ON m.id=r.item_id
      WHERE NOT m.source_managed AND m.deleted_at IS NULL AND r.provider_code='native' AND r.content IS NULL
)
SELECT locator::uuid FROM pointers
 WHERE locator ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
   AND NOT EXISTS (SELECT FROM public.files WHERE id::text=locator)
