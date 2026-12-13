WITH page AS MATERIALIZED (
    SELECT m.id AS item_id, m.title, m.keywords, m.media_type, coalesce(d.content_hash,m.content_hash) AS content_hash,
           coalesce(d.summary_content_hash,'') AS summary_hash, m.semantic_fingerprint
    FROM public.memory_items m
    LEFT JOIN (/* document sources */) d ON m.node_kind='document' AND m.id=d.id
    WHERE ($1::uuid IS NULL OR m.id > $1)
      AND ((/* eligible projection */) OR (/* eligible document */))
    ORDER BY m.id
    FOR UPDATE OF m /* skip busy */ LIMIT 250
)
SELECT n.*, EXISTS (/* complete projection */) AS complete
FROM page n ORDER BY n.item_id
