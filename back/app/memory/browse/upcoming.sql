/* browse selection */,
admitted AS MATERIALIZED (
    SELECT p.id,p.item,m.search_text,m.temporal
    FROM potential p JOIN public.memory_items m ON m.id=p.id AND m.deleted_at IS NULL
    CROSS JOIN criteria search
    CROSS JOIN LATERAL (/* media analysis admission */) media
    WHERE media.decision=1 AND current_setting('transaction_isolation')='read committed'
      AND (m.node_kind <> 'document' OR (
          m.metadata->>'document_source_revision' = p.item->>'document_revision'
          AND m.metadata->>'document_summary_hash' = p.item->'metadata'->>'document_summary_hash'
          AND m.title = p.item->>'title' AND m.keywords = p.item->'keywords'
      ))
      AND NOT EXISTS (SELECT FROM public.memory_contact_items d WHERE d.item_id=p.id
          AND (d.owner_agent_id<>$1 OR d.contact_item_id IS DISTINCT FROM search.contact_context))
      AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items d
          JOIN public.memory_topic_contact_scopes s ON s.id=d.scope_id WHERE d.item_id=p.id
          AND (s.owner_agent_id<>$1 OR s.contact_item_id IS DISTINCT FROM search.contact_context))
)
SELECT p.id,p.temporal,
       p.item || jsonb_build_object('urls',ARRAY(SELECT url FROM public.memory_urls WHERE memory_node_id=p.id
                            AND p.item->>'node_kind'<>'document' ORDER BY url COLLATE "C")) AS item,
       left(p.search_text,801) AS excerpt,
       ARRAY(SELECT s.source_ref::text FROM public.memory_sources s WHERE s.item_id=p.id ORDER BY s.created_at,s.id) AS refs,
       ARRAY(SELECT jsonb_build_object('uri','memory://'||a.id::text,'revision',a.item->'revision',
          'recorded_at',a.item->'created_at','source_refs',ARRAY(SELECT s.source_ref FROM public.memory_sources s WHERE s.item_id=a.id ORDER BY s.created_at,s.id LIMIT 3),
          'excerpt',left(a.search_text,400))
          FROM (
              -- Opposite links describe one conflict. Keep its earliest edge for ordering.
              SELECT DISTINCT ON (counterpart) edge.id,
                  CASE WHEN edge.source_item_id=p.id THEN edge.target_item_id ELSE edge.source_item_id END AS counterpart
              FROM public.memory_links edge
              WHERE edge.relation_type='contradicts' AND NOT edge.suggested AND edge.deleted_at IS NULL
                AND p.id IN (edge.source_item_id,edge.target_item_id)
              ORDER BY counterpart,edge.id
          ) l JOIN admitted a ON a.id=l.counterpart
          WHERE a.item->>'node_kind'='memory'
          ORDER BY l.id LIMIT 3) AS conflicts
FROM admitted p
WHERE jsonb_typeof(p.temporal)='object'
  AND (p.temporal->>'year' IS NULL OR (p.temporal->>'year')::int BETWEEN $3 AND $4)
