), locations AS (
    SELECT id,user_id FROM paths WHERE $1 IS NULL AND $7::boolean
    UNION
    SELECT id,user_id FROM selected WHERE id IS NOT NULL
    UNION
    SELECT t.id,t.user_id FROM locations b JOIN public.document_tags t
    ON t.parent_id=b.id AND t.user_id=b.user_id AND t.deleted_at IS NULL
    WHERE NOT $7
), members AS (
    SELECT a.document_id AS id,b.user_id FROM locations b
    JOIN public.document_tag_assignments a ON a.tag_id=b.id
    UNION
    SELECT n.document_id,n.user_id FROM members m JOIN public.document_nesting n
    ON n.parent_document_id=m.id AND n.user_id=m.user_id
), lineage AS (
    SELECT f.id,f.parent_id,f.user_id,f.info,ARRAY[f.id] AS trail FROM folders f WHERE f.id=$1
    UNION ALL
    SELECT f.id,f.parent_id,f.user_id,f.info,l.trail||f.id FROM lineage l
    JOIN folders f ON f.id=l.parent_id AND f.user_id=l.user_id
    WHERE NOT f.id=ANY(l.trail) AND cardinality(l.trail)<100
), agent_documents AS (/* attachment actor */), entries AS (
    SELECT t.id,t.name,true AS folder,t.info FROM folders t CROSS JOIN selected s
    WHERE (NOT $7 OR t.id IN (SELECT id FROM paths))
      AND ((s.id IS NULL AND (NOT $7 OR NOT EXISTS(SELECT FROM paths p WHERE p.id=t.parent_id)))
           OR (t.parent_id=s.id AND t.user_id=s.user_id))
    UNION ALL
    SELECT d.id,d.name,false,jsonb_build_object(
        'uri',(CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END)||d.id,
        'name',d.name,'is_collection',false,'media_type',d.media_type,'size',d.size_bytes,
        'capabilities',CASE WHEN NOT $7 THEN ARRAY['info','read','copy']
           WHEN d.can_write THEN ARRAY['info','read','copy','search','write','append','edit']
           ELSE ARRAY['info','read','copy','search'] END,
        'revision',CASE WHEN $7 THEN item.revision END,
        'checksum',CASE WHEN $7 THEN item.content_hash END,
        'modified_at',CASE WHEN $7 THEN item.updated_at END,
        'metadata',CASE WHEN $7 THEN jsonb_build_object('document_format',d.document_format,'temporal',item.temporal)
                        ELSE '{}'::jsonb END
    ) || CASE WHEN $7 AND $3 IS NULL AND d.document_format<>'data'
        AND jsonb_typeof(item.metadata->'document_attachments')='array'
        AND item.metadata->'document_attachments'<>'[]'::jsonb
        AND EXISTS(SELECT FROM agent_documents a WHERE a.node_kind='document' AND a.id=d.id)
        THEN jsonb_build_object('attachment_collection_uri','document://'||d.id||'/attachments/')
        ELSE '{}'::jsonb END
    FROM readable d JOIN public.documents item ON item.id=d.id
    WHERE NOT d.folder AND ($1 IS NOT NULL OR $7)
      AND (($1 IS NOT NULL) = EXISTS(SELECT FROM members m WHERE m.id=d.id))
), page AS (
    SELECT * FROM entries WHERE strpos(lower(name),lower($8::text))>0
    ORDER BY folder DESC, lower(name),id OFFSET $9 LIMIT $11
)
SELECT s.info,COALESCE((SELECT jsonb_agg(info ORDER BY folder DESC,lower(name),id) FROM page),'[]'),
       COALESCE((SELECT jsonb_agg(info ORDER BY cardinality(trail) DESC) FROM lineage),'[]')
FROM selected s
