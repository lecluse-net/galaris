, criteria AS (
    SELECT o.*,websearch_to_tsquery('simple',lookup) AS lexical,
        CASE WHEN fields IS NOT NULL THEN to_tsquery('simple',fields)
             ELSE websearch_to_tsquery('simple',lookup) END AS wanted,
        phraseto_tsquery('simple',lookup) AS phrase,$3::text::public.vector AS vector
    FROM options o
), evidence AS (
    SELECT s.id,s.uri,s.matched,d.matched_on,CASE WHEN o.dated THEN s.matched END AS preferred,p.id AS passage,p.position,
        (s.source_kind='document' AND /* title vector */ @@ o.phrase) AS by_title,
        o.reference IS NULL AND (p.position=0 OR p.id IS NULL) AND (
            /* generated vector */ @@ o.lexical OR
            (s.source_kind='document' AND (
                s.native_vector @@ websearch_to_tsquery('simple',o.query)
                OR /* title vector */ @@ o.lexical OR /* summary vector */ @@ o.lexical))
            OR (o.dated AND o.lookup='')) AS by_metadata,
        (p.search_vector_folded @@ o.wanted OR (o.dated AND o.lookup='' AND p.position=0)) AS literal,
        coalesce(ts_rank_cd(p.search_vector_folded,o.wanted,32),0) AS relevance,
        CASE WHEN s.embedding_model_key=o.model AND p.embedding IS NOT NULL
            AND public.vector_dims(p.embedding)=public.vector_dims(o.vector)
            THEN 1-(p.embedding OPERATOR(public.<=>) o.vector) ELSE 0 END AS similarity,
        CASE WHEN cardinality(o.tokens)>1 THEN
            EXISTS(SELECT FROM unnest(o.tokens) token WHERE p.search_vector_folded @@ plainto_tsquery('simple',token))
            AND NOT EXISTS(SELECT FROM unnest(o.tokens) token WHERE NOT EXISTS(
                SELECT FROM public.resource_index_passages fragment WHERE fragment.content_id=s.content_id
                    AND fragment.search_vector_folded @@ plainto_tsquery('simple',token)))
        ELSE false END AS distributed
    FROM eligible s CROSS JOIN criteria o LEFT JOIN dates d ON d.id=s.id LEFT JOIN public.resource_index_passages p ON p.content_id=s.content_id
    WHERE (NOT o.dated OR d.matched_on IS NOT NULL) AND (o.reference IS NULL OR s.title ~* o.reference OR EXISTS(
        SELECT FROM public.resource_index_passages anchor WHERE anchor.content_id=s.content_id AND anchor.text ~* o.reference))
), scored AS (
    SELECT *, (literal OR distributed OR similarity>=0.5) AS body,
        relevance + CASE WHEN by_metadata THEN 0.05 ELSE 0 END
        + CASE WHEN by_title THEN 2 ELSE 0 END + CASE WHEN distributed THEN 0.025 ELSE 0 END
        + greatest(0,similarity)*0.6 AS score
    FROM evidence WHERE by_metadata OR literal OR distributed OR similarity>=0.5
), ranked AS (
    SELECT *,row_number() OVER (PARTITION BY uri ORDER BY score DESC,id,position) AS priority FROM scored
), selected AS (
    SELECT * FROM ranked WHERE priority<=3 ORDER BY preferred DESC,matched_on DESC NULLS LAST,score DESC,matched DESC,id,priority LIMIT (SELECT bound FROM options)
)
SELECT s.id,s.source_kind,s.source_key,s.content_id,s.uri,s.fingerprint,s.binding,s.generation,s.node,
    coalesce(s.title,'') AS title,s.revision,s.matched,
    (r.body IS NOT TRUE AND s.source_kind='document' AND coalesce(s.summary,'')<>'' AND EXISTS (SELECT FROM public.documents d WHERE d.id=s.source_key AND d.summary_media_type='text/html')) AS html,
    CASE WHEN r.body THEN p.text ELSE coalesce(nullif(s.summary,''),nullif(s.generated_summary,''),s.title,'') END AS excerpt
FROM selected r JOIN eligible s ON s.id=r.id LEFT JOIN public.resource_index_passages p ON p.id=r.passage
ORDER BY r.preferred DESC,r.matched_on DESC NULLS LAST,r.score DESC,r.matched DESC,r.id,r.priority
