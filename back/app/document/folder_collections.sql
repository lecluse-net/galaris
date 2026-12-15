-- Only placed documents can make a collection discoverable. The upward
-- walks below preserve the placing user's namespace, even across nesting.
WITH RECURSIVE candidates AS (
    SELECT d.id,d.title AS name,d.media_type,d.size_bytes,d.document_format,
           d.owner_user_id,d.owner_agent_id,d.share_id,d.read_only,false AS folder
    FROM public.documents d
    WHERE d.deleted_at IS NULL AND d.document_format NOT IN ('dataset','process')
      AND (/* include unfiled */ EXISTS (SELECT FROM public.document_tag_assignments a WHERE a.document_id=d.id)
           OR EXISTS (SELECT FROM public.document_nesting n WHERE n.document_id=d.id))
    UNION ALL
    SELECT t.id,t.name,'inode/directory',NULL,'folder',t.user_id,NULL,t.share_id,true,true
    FROM public.document_tags t WHERE t.deleted_at IS NULL
), readable AS MATERIALIZED (
    SELECT candidate.* /* browser rights */ FROM (
        SELECT c.*,s.global_access,s.group_access,false AS orphan_process
        FROM candidates c JOIN public.share_configs s ON s.id=c.share_id
        WHERE s.deleted_at IS NULL AND s.resource_kind='document'
    ) candidate JOIN (/* catalogue rights */) acl ON acl.share_id=candidate.share_id
), seeds AS (
    SELECT r.id,t.user_id FROM readable r
    JOIN public.document_tag_assignments a ON a.document_id=r.id
    JOIN public.document_tags t ON t.id=a.tag_id AND t.deleted_at IS NULL
    WHERE NOT r.folder
    UNION
    SELECT r.id,n.user_id FROM readable r JOIN public.document_nesting n ON n.document_id=r.id
    WHERE NOT r.folder
), ancestors AS (
    SELECT id,user_id FROM seeds
    UNION
    SELECT n.parent_document_id,n.user_id FROM ancestors a JOIN public.document_nesting n
    ON n.document_id=a.id AND n.user_id=a.user_id
), paths AS (
    SELECT t.id,t.parent_id,t.user_id FROM ancestors d
    JOIN public.document_tag_assignments a ON a.document_id=d.id
    JOIN public.document_tags t ON t.id=a.tag_id AND t.user_id=d.user_id AND t.deleted_at IS NULL
    UNION
    SELECT t.id,t.parent_id,t.user_id FROM paths p JOIN public.document_tags t
    ON t.id=p.parent_id AND t.user_id=p.user_id AND t.deleted_at IS NULL
), folders AS (
    SELECT t.id,t.parent_id,t.user_id,t.name,
        jsonb_build_object(
            'uri','document://folders/' || t.id || '/','name',t.name,'is_collection',true,
            'media_type','inode/directory','size',NULL,'capabilities',ARRAY['info','list','read'],
            'metadata',jsonb_build_object('document_folder',true,'icon',t.icon,
                                          'offset_unit','item','read_page_size',200)
        ) AS info
    FROM public.document_tags t WHERE t.deleted_at IS NULL AND
        (t.id IN (SELECT id FROM paths) OR t.id IN (SELECT id FROM readable WHERE folder))
), selected AS (
    SELECT id,user_id,info FROM folders WHERE id=$1::uuid
    UNION ALL
    SELECT NULL,NULL,jsonb_build_object(
        'uri','document://folders/','name','Folders','is_collection',true,
        'media_type','inode/directory','size',NULL,'capabilities',ARRAY['info','list'],
        'metadata',jsonb_build_object('document_folder',true,'icon',NULL)
    ) WHERE $1 IS NULL
), branch AS (
    SELECT id,user_id FROM selected WHERE id IS NOT NULL AND NOT $7::boolean
    UNION
    SELECT t.id,t.user_id FROM branch b JOIN public.document_tags t
    ON t.parent_id=b.id AND t.user_id=b.user_id AND t.deleted_at IS NULL
), members AS (
    SELECT a.document_id AS id,b.user_id FROM branch b
    JOIN public.document_tag_assignments a ON a.tag_id=b.id
    UNION
    SELECT n.document_id,n.user_id FROM members m JOIN public.document_nesting n
    ON n.parent_document_id=m.id AND n.user_id=m.user_id
), entries AS (
    SELECT t.id,t.name,true AS folder,t.info FROM folders t CROSS JOIN selected s
    WHERE NOT $7 AND (s.id IS NULL OR (t.parent_id=s.id AND t.user_id=s.user_id))
    UNION ALL
    SELECT d.id,d.name,false,jsonb_build_object(
        'uri','document://' || d.id,'name',d.name,'is_collection',false,
        'media_type',d.media_type,'size',d.size_bytes,'capabilities',ARRAY['info','read','copy'],
        'metadata','{}'::jsonb
    )
    FROM readable d WHERE NOT d.folder AND d.id IN (SELECT id FROM members)
), matches AS (
    SELECT * FROM entries WHERE strpos(lower(name),lower($8::text))>0
), page AS (
    SELECT * FROM matches ORDER BY folder DESC,lower(name),id OFFSET $9 LIMIT $10
)
SELECT s.info,COALESCE((SELECT jsonb_agg(info ORDER BY folder DESC,lower(name),id) FROM page),'[]'),
       (SELECT count(*) FROM matches)
FROM selected s
