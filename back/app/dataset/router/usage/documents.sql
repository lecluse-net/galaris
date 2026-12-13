WITH matches AS MATERIALIZED (
    SELECT candidate.id, candidate.title
    FROM (
        /* candidates */
        AND d.document_format NOT IN ('dataset','process')
        AND EXISTS (SELECT FROM unnest($1::text[]) u(uri) WHERE
            strpos(d.content, u.uri) > 0 OR d.metadata->'dataset_attachments' @> jsonb_build_array(u.uri))
    ) candidate
    CROSS JOIN LATERAL (/* access */) acl
    WHERE acl.allowed OR ($5 AND EXISTS (
        SELECT FROM public.share_effective_access e
        WHERE e.share_id=candidate.share_id AND e.agent_id IS NOT NULL
    ))
), page AS (
    SELECT * FROM matches ORDER BY id LIMIT $7 OFFSET $8
)
SELECT (SELECT count(*) FROM matches), COALESCE(jsonb_agg(jsonb_build_object(
    'id','document:' || id, 'label',title, 'relation','document_reference',
    'url','/documents?document_id=' || id, 'uri','document://' || id,
    'last_used_at',NULL) ORDER BY id),'[]'::jsonb) FROM page
