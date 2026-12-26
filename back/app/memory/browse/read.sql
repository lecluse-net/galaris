/* browse selection */,
filtered AS MATERIALIZED (
    -- Keep the count and sort narrow. The full item is only needed on the page.
    SELECT s.id, s.node_kind, s.can_write, s.companion_id, s.anchor, s.score,
           s.visibility, s.created_at, /* sort key */ AS sort_key,
           CASE WHEN $9::jsonb IS NOT NULL THEN picked.match_at
                WHEN s.calendar_candidate THEN c.target END AS match_at
    FROM eligible s CROSS JOIN criteria c
    /* owner order join */
    LEFT JOIN jsonb_to_recordset(coalesce($9::jsonb, '[]'::jsonb)) picked(
        id uuid, anchor jsonb, match_at timestamptz
    ) ON picked.id = s.id
        AND coalesce(s.anchor, 'null'::jsonb) = coalesce(picked.anchor, 'null'::jsonb)
    WHERE CASE WHEN $9::jsonb IS NOT NULL THEN picked.id IS NOT NULL
               WHEN NOT s.calendar_candidate THEN true ELSE (
            (s.anchor->>'year' IS NULL OR (s.anchor->>'year')::integer = extract(year FROM c.wall))
        AND (s.anchor->>'month' IS NULL OR (s.anchor->>'month')::integer = extract(month FROM c.wall))
        AND (s.anchor->>'day' IS NULL OR (s.anchor->>'day')::integer = extract(day FROM c.wall))
        AND (s.anchor->>'weekday' IS NULL OR (s.anchor->>'weekday')::integer = extract(isodow FROM c.wall))
        AND (s.anchor->>'hour' IS NULL OR (s.anchor->>'hour')::integer = extract(hour FROM c.wall))
        AND (s.anchor->>'minute' IS NULL OR (s.anchor->>'minute')::integer = extract(minute FROM c.wall))
    ) END
), summary AS (
    SELECT count(*) AS total FROM filtered
), page AS MATERIALIZED (
    SELECT s.*, projection.item
    FROM (
        SELECT p.* FROM filtered p
        ORDER BY /* page order */ OFFSET $3 LIMIT $4
    ) s
    CROSS JOIN LATERAL (/* browse item */) projection
), hydrated AS MATERIALIZED (
    SELECT p.*, urls.list AS urls, refs.list AS source_refs,
           media.decision AS media_decision, media.remote_checks, media.local_checks,
           media.contact_checks, media.catalogue_checks, coalesce(
        CASE WHEN p.item->>'node_kind' = 'document' THEN
            (SELECT left(d.search_text, 801) FROM public.documents d WHERE d.id = p.id)
        ELSE (SELECT left(m.search_text, 801) FROM public.memory_items m WHERE m.id = p.id) END,
        ''
    ) AS excerpt_text
    FROM page p
    CROSS JOIN LATERAL (/* media analysis admission */) media
    CROSS JOIN LATERAL (
        SELECT ARRAY(
            SELECT l.url FROM (
                SELECT u.url FROM public.document_urls u
                WHERE p.item->>'node_kind' = 'document' AND u.document_id = p.id
                UNION ALL
                SELECT u.url FROM public.memory_urls u
                WHERE p.item->>'node_kind' <> 'document' AND u.memory_node_id = p.id
                  AND (p.item->>'managed_source_kind' IS DISTINCT FROM 'file_catalogue' OR EXISTS (
                      SELECT FROM visible_catalogue e WHERE e.node_id = p.id AND e.uri = u.url
                  ))
            ) l ORDER BY l.url COLLATE "C"
        ) AS list
    ) urls
    CROSS JOIN LATERAL (
        SELECT ARRAY(
            SELECT s.source_ref FROM (
                SELECT s.source_ref, s.created_at, s.id FROM public.document_sources s
                WHERE p.item->>'node_kind' = 'document' AND s.document_id = p.id
                UNION ALL
                SELECT s.source_ref, s.created_at, s.id FROM public.memory_sources s
                WHERE p.item->>'node_kind' <> 'document' AND s.item_id = p.id
            ) s ORDER BY s.created_at, s.id
        ) AS list
    ) refs
)
SELECT summary.*, coalesce((SELECT jsonb_agg(jsonb_build_object(
    'id', p.id,
    'long_text', char_length(p.excerpt_text) > 800,
    'fingerprint', (SELECT m.semantic_fingerprint FROM public.memory_items m WHERE m.id = p.id),
    'media_decision', p.media_decision,
    'contact_checks', p.contact_checks,
    'local_checks', p.local_checks,
    'hit', jsonb_build_object(
    'item', p.item || jsonb_build_object(
        'temporal', CASE WHEN jsonb_typeof(p.anchor) = 'object' THEN
            '{"year":null,"month":null,"day":null,"weekday":null,"hour":null,"minute":null}'::jsonb
            || p.anchor END,
        'urls', p.urls, 'primary_url',
        CASE WHEN p.item->>'primary_url' = ANY(p.urls) THEN p.item->>'primary_url' END),
    'excerpt', CASE WHEN char_length(p.excerpt_text) > 800 THEN
        regexp_replace(left(p.excerpt_text, 799), '[[:space:]]+$', '') || '…'
        ELSE p.excerpt_text END,
    'score', p.score, 'source_refs', p.source_refs, 'temporal_match_at', p.match_at,
    'semantic_similarity', NULL, 'structural_path', '[]'::jsonb, 'retrieval_sources', '[]'::jsonb,
    'conflicts', '[]'::jsonb, 'passages', '[]'::jsonb
    )
) ORDER BY /* page order */) FROM hydrated p), '[]'::jsonb) AS hits,
coalesce((SELECT jsonb_agg(to_jsonb(entry))
    FROM visible_catalogue entry WHERE entry.node_id IN (
        SELECT p.id FROM page p WHERE p.item->>'managed_source_kind' = 'file_catalogue'
        UNION ALL
        SELECT unnest(h.catalogue_checks) FROM hydrated h WHERE h.media_decision = 4
    )), '[]'::jsonb) AS catalogue,
coalesce((SELECT jsonb_agg(DISTINCT proof.entry)
    FROM hydrated h CROSS JOIN LATERAL jsonb_array_elements(h.remote_checks) proof(entry)
    WHERE h.media_decision = 4), '[]'::jsonb) AS remote_media
FROM summary
