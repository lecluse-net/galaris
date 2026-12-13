-- Continue the shared folder visibility query. The item-by-item ACL is
-- applied before pagination, including for documents reached by nesting.
), members AS (
    SELECT a.document_id AS id,s.user_id FROM selected s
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
    SELECT t.id,t.name,true AS folder,t.info FROM folders t CROSS JOIN selected s
    WHERE s.id IS NULL OR (t.parent_id=s.id AND t.user_id=s.user_id)
    UNION ALL
    SELECT d.id,d.name,false,jsonb_build_object(
        'uri',(CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END)||d.id,
        'name',d.name,'is_collection',false,'media_type',d.media_type,'size',d.size_bytes,
        'capabilities',ARRAY['info','read'],'revision',item.revision,
        'checksum',item.content_hash,'modified_at',item.updated_at,
        'metadata',jsonb_build_object('document_format',d.document_format,'temporal',item.temporal)
    )
    FROM readable d JOIN public.documents item ON item.id=d.id
    WHERE NOT d.folder AND d.document_format='text' AND item.provider_code='native' AND item.storage_kind='text' AND d.id IN (SELECT id FROM members)
), page AS (
    SELECT * FROM entries ORDER BY folder DESC, lower(name),id OFFSET $4 LIMIT $5
)
SELECT s.info,COALESCE((SELECT jsonb_agg(info ORDER BY folder DESC,lower(name),id) FROM page),'[]'),
       COALESCE((SELECT jsonb_agg(info ORDER BY cardinality(trail) DESC) FROM lineage),'[]')
FROM selected s
