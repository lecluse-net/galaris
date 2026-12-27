-- Continue the shared folder visibility query. The item-by-item ACL is
-- applied before pagination, including for documents reached by nesting.
), branch AS (
    SELECT id,user_id FROM selected WHERE id IS NOT NULL
    UNION
    SELECT t.id,t.user_id FROM folders t JOIN branch b
      ON t.parent_id=b.id AND t.user_id=b.user_id WHERE $7::boolean
), members AS (
    SELECT a.document_id AS id,s.user_id FROM branch s
    JOIN public.document_tag_assignments a ON a.tag_id=s.id
    UNION
    SELECT n.document_id,n.user_id FROM members m JOIN public.document_nesting n
    ON n.parent_document_id=m.id AND n.user_id=m.user_id
), lineage AS (
    SELECT f.id,f.parent_id,f.user_id,f.info,ARRAY[f.id] AS trail FROM folders f WHERE f.id=$1
    UNION ALL
    SELECT f.id,f.parent_id,f.user_id,f.info,l.trail||f.id FROM lineage l
    JOIN folders f ON f.id=l.parent_id AND f.user_id=l.user_id
    WHERE NOT f.id=ANY(l.trail) AND cardinality(l.trail)<100
), entries AS (
    SELECT t.id,t.name,true AS folder,t.info,'' AS excerpt FROM folders t CROSS JOIN selected s
    WHERE (s.id IS NULL OR EXISTS (SELECT FROM branch b WHERE b.id=t.parent_id AND b.user_id=t.user_id))
      AND NOT $8::boolean AND ($6::text IS NULL OR strpos(lower(t.name),lower($6))>0)
    UNION ALL
    SELECT d.id,d.name,false,jsonb_build_object(
        'uri',(CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END)||d.id,
        'name',d.name,'is_collection',false,'media_type',d.media_type,'size',d.size_bytes,
        'capabilities',ARRAY['info','read'],'revision',item.revision,
        'checksum',item.content_hash,'modified_at',item.updated_at,
        'metadata',jsonb_build_object('document_format',d.document_format,'temporal',item.temporal)
    ), CASE WHEN $8 AND pos.body>0
         THEN substring(item.search_text FROM greatest(1,pos.body-100) FOR 400) ELSE '' END
    FROM readable d JOIN public.documents item ON item.id=d.id
    CROSS JOIN LATERAL (SELECT CASE WHEN $8 THEN strpos(lower(item.search_text),lower($6)) ELSE 0 END AS body) pos
    WHERE NOT d.folder AND (d.document_format IN ('text','mindmap') OR position('.' in d.document_format)>0) AND item.provider_code='native' AND item.storage_kind IN ('text','file') AND d.id IN (SELECT id FROM members)
      AND ($6 IS NULL OR strpos(lower(d.name),lower($6))>0 OR pos.body>0)
), page AS (
    SELECT * FROM entries ORDER BY folder DESC, lower(name),id OFFSET $4 LIMIT $5
)
SELECT s.info,COALESCE((SELECT jsonb_agg(CASE WHEN $6 IS NULL THEN info ELSE jsonb_build_object('resource',info,'excerpt',excerpt) END ORDER BY folder DESC,lower(name),id) FROM page),'[]'),
       COALESCE((SELECT jsonb_agg(info ORDER BY cardinality(trail) DESC) FROM lineage),'[]')
FROM selected s
