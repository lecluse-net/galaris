WITH scores AS (
    SELECT c.item_id,max(1.0-(s.embedding OPERATOR(public.<=>) c.embedding)) AS score
    FROM public.memory_embedding_chunks s
    JOIN public.memory_embedding_chunks c ON c.model_key=s.model_key
        AND c.dimensions=s.dimensions AND c.item_id<>s.item_id
    JOIN public.memory_items candidate ON candidate.id=c.item_id
        AND candidate.semantic_fingerprint=c.source_fingerprint AND candidate.deleted_at IS NULL
    WHERE s.item_id=$1 AND s.model_key=$2 AND s.source_fingerprint=$3 AND candidate.owner_agent_id=$4
    GROUP BY c.item_id
), ranked AS (
    SELECT * FROM scores WHERE score >= $5 ORDER BY score DESC,item_id LIMIT 10
)
SELECT m.id,m.revision,m.title,m.search_text,m.temporal,m.metadata->'atomic_fact' AS fact,
       m.managed_source_kind,m.source_managed OR m.node_kind IN ('document','file','attachment','directory') AS backed,
       coalesce(m.updated_at,m.created_at) AS meaningful_at,m.old_at IS NOT NULL AS old,
       m.semantic_fingerprint,r.score,
       (SELECT contact_item_id FROM public.memory_contact_items WHERE item_id=m.id) AS contact,
       ARRAY(SELECT scope_id FROM public.memory_topic_contact_items WHERE item_id=m.id ORDER BY scope_id) AS topics
FROM public.memory_items m LEFT JOIN ranked r ON r.item_id=m.id
WHERE m.deleted_at IS NULL AND m.owner_agent_id=$4 AND (m.id=$1 OR r.item_id IS NOT NULL)
ORDER BY m.id=$1 DESC,r.score DESC,m.id
FOR SHARE OF m
