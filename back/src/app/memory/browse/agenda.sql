/* browse selection */
SELECT m.id, m.title, m.revision, left(m.search_text, 1200) AS excerpt, m.temporal
FROM potential p JOIN public.memory_items m ON m.id=p.id AND m.deleted_at IS NULL
CROSS JOIN LATERAL (/* media analysis admission */) media
WHERE media.decision = 1
  AND current_setting('transaction_isolation') = 'read committed'
  AND jsonb_typeof(m.temporal) = 'object'
  AND (m.temporal->>'year' IS NULL OR (m.temporal->>'year')::int BETWEEN $3 AND $4)
  AND (m.node_kind <> 'document' OR (
      m.metadata->>'document_source_revision' = p.item->>'document_revision'
      AND m.metadata->>'document_summary_hash' = p.item->'metadata'->>'document_summary_hash'
      AND m.title = p.item->>'title' AND m.keywords = p.item->'keywords'
  ))
  AND NOT EXISTS (SELECT FROM public.memory_contact_items d WHERE d.item_id=p.id)
  AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items d WHERE d.item_id=p.id)
ORDER BY m.id LIMIT 10001
