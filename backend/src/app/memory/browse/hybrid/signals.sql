/* browse selection */,
-- A rank bonus cannot add an item to the answer or bypass a live filter.
snapshots AS (
    SELECT * FROM jsonb_to_recordset($3) AS s(
        id uuid, revision integer, lock_version integer, content_hash text,
        fingerprint text, seed integer
    )
), links AS MATERIALIZED (
    SELECT l.source_item_id AS id,l.target_item_id AS neighbor, l.confidence
    FROM public.memory_links l JOIN snapshots s ON s.id=l.source_item_id
    WHERE NOT l.suggested AND l.deleted_at IS NULL
    UNION ALL
    SELECT l.target_item_id,l.source_item_id,l.confidence
    FROM public.memory_links l JOIN snapshots s ON s.id=l.target_item_id
    WHERE NOT l.suggested AND l.deleted_at IS NULL
), checked AS MATERIALIZED (
    SELECT p.id, p.item
    FROM potential p
    CROSS JOIN LATERAL (/* media analysis admission */) media
    WHERE p.id IN (SELECT id FROM snapshots UNION SELECT neighbor FROM links)
      AND media.decision = 1
      -- A remote file outside the admitted page has no current provider proof.
      AND (p.item->>'managed_source_kind' IS DISTINCT FROM 'file_catalogue'
           OR p.id IN (SELECT id FROM snapshots))
), seeds AS MATERIALIZED (
    SELECT c.id,c.item,s.seed FROM checked c JOIN snapshots s ON s.id=c.id
    WHERE (c.item->>'revision')::int=s.revision
      AND (c.item->>'lock_version')::int=s.lock_version
      AND c.item->>'content_hash'=s.content_hash
      AND s.fingerprint IS NOT DISTINCT FROM
          (SELECT m.semantic_fingerprint FROM public.memory_items m WHERE m.id=c.id)
), admitted_links AS MATERIALIZED (
    SELECT s.id,s.seed,l.neighbor,greatest(0,least(l.confidence,1)) AS strength
    FROM links l JOIN seeds s ON s.id=l.id JOIN checked c ON c.id=l.neighbor
    WHERE l.confidence > '-Infinity'::float8 AND l.confidence < 'Infinity'::float8
), graph AS (
    SELECT DISTINCT ON (neighbor) neighbor, seed, strength
    FROM admitted_links WHERE strength>=0.75
    ORDER BY neighbor, seed, strength DESC
), selected_graph AS (
    SELECT * FROM graph ORDER BY seed, strength DESC, neighbor LIMIT $4
), suggested AS (
    SELECT l.target_item_id AS id,max(greatest(0,least(l.confidence,1))) AS strength
    FROM public.memory_links l JOIN seeds s ON s.id=l.target_item_id
    JOIN public.memory_items topic ON topic.id=l.source_item_id AND topic.deleted_at IS NULL
      AND (topic.owner_agent_id=$1 OR (topic.source_managed AND topic.managed_source_kind='topic'
           AND topic.owner_agent_id IS NULL AND topic.owner_user_id IS NULL))
      AND (topic.valid_from IS NULL OR topic.valid_from<=statement_timestamp())
      AND (topic.valid_until IS NULL OR topic.valid_until>statement_timestamp())
    WHERE l.suggested AND l.deleted_at IS NULL AND l.relation_type='topic_membership_candidate'
      AND l.confidence > '-Infinity'::float8 AND l.confidence < 'Infinity'::float8
    GROUP BY l.target_item_id
), degree AS (
    SELECT id,ln(1+sum(strength)) AS value FROM admitted_links GROUP BY id
), origins AS (
    SELECT m.item_id, CASE
        WHEN evidence.origin IS NOT NULL AND NOT EXISTS (
            SELECT FROM jsonb_array_elements(evidence.entries) e
            WHERE e->>'uri' IS DISTINCT FROM evidence.origin
        ) THEN 'resource:' || evidence.origin
        WHEN m.source_kind IN ('work','work_outcome','conversation_round','document','document_summary')
            THEN regexp_replace(regexp_replace(m.source_ref,'^document_summary:', 'document:'),
                 '^((work|conversation_round|document):[0-9a-fA-F-]{36})(:.*)?$', '\1')
        ELSE m.source_kind || ':' || m.source_ref END AS origin
    FROM public.memory_sources m JOIN seeds s ON s.id=m.item_id
    CROSS JOIN LATERAL (
        SELECT CASE WHEN jsonb_typeof(m.metadata->'source_evidence')='array'
               THEN m.metadata->'source_evidence' ELSE '[]'::jsonb END AS entries,
               m.metadata#>>'{source_evidence,0,uri}' AS origin
    ) evidence
), authority AS (
    SELECT item_id,ln(1+count(DISTINCT origin)::float8) AS value FROM origins GROUP BY item_id
)
SELECT s.id,coalesce(s.item->>'updated_at',s.item->>'created_at')::timestamptz AS changed_at,
       coalesce(g.strength,0) AS confirmed,coalesce(t.strength,0) AS suggested,
       CASE WHEN d.value IS NULL THEN 0 WHEN max(d.value) OVER ()=min(d.value) OVER () THEN 1
            ELSE (d.value-min(d.value) OVER ())/(max(d.value) OVER ()-min(d.value) OVER ()) END AS centrality,
       CASE WHEN a.value IS NULL THEN 0 WHEN max(a.value) OVER ()=min(a.value) OVER () THEN 1
            ELSE (a.value-min(a.value) OVER ())/(max(a.value) OVER ()-min(a.value) OVER ()) END AS authority
FROM seeds s
LEFT JOIN selected_graph g ON g.neighbor=s.id
LEFT JOIN suggested t ON t.id=s.id
LEFT JOIN degree d ON d.id=s.id
LEFT JOIN authority a ON a.item_id=s.id
