/* browse selection */
SELECT jsonb_build_object(
           'id', p.id, 'revision', p.item->'revision', 'lock_version', p.item->'lock_version',
           'content_hash', p.item->'content_hash', 'fingerprint', m.semantic_fingerprint
       ) AS snapshot,
       p.item->>'title' AS title, p.anchor,
       CASE WHEN NOT $3::boolean THEN ''
            WHEN p.item->>'node_kind' = 'document' THEN
                coalesce((SELECT left(d.search_text, 801) FROM public.documents d WHERE d.id=p.id), '')
            ELSE coalesce(left(m.search_text, 801), '') END AS excerpt,
       coalesce($3 AND m.node_kind='memory' AND m.temporal IS NULL AND NOT m.source_managed
           AND ($4::text IS NULL OR m.search_vector_folded @@ to_tsquery('simple', $4)), false) AS can_date_event,
       media.decision > 1
           OR p.item->>'managed_source_kind' IS NOT DISTINCT FROM 'file_catalogue' AS needs_provider
FROM potential p
LEFT JOIN public.memory_items m ON m.id = p.id
CROSS JOIN LATERAL (/* media analysis admission */) media
-- A denied source must not occupy a slot or affect recall_truncated.
WHERE media.decision NOT IN (0, 2)
ORDER BY p.score DESC, p.id
