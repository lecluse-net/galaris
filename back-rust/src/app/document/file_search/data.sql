WITH readable AS (
    SELECT candidate.* FROM (
        SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM public.documents d
        JOIN public.share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
        WHERE ($1::uuid IS NULL OR d.id=$1) AND d.document_format='data' AND d.deleted_at IS NULL
          AND d.provider_code='native' AND d.storage_kind='text'
    ) candidate CROSS JOIN LATERAL (/* live access */) acl
    WHERE acl.allowed OR (candidate.owner_agent_id=$3 AND $4::text IS NOT NULL AND starts_with(candidate.creation_key,$4))
), ranked AS (
    SELECT d.*,websearch_to_tsquery('simple',$5) AS query,
           to_tsvector('simple',concat_ws(' ',d.title,coalesce(d.summary_content,''),d.keywords::text,d.content)) AS vector
    FROM readable d
)
SELECT jsonb_build_object('uri','data://'||id,'name',title,'media_type','application/json','size',size_bytes,
           'revision',revision,'lock_version',lock_version,'modified_at',updated_at,
           'is_collection',false,'metadata',jsonb_build_object('resource_type','dataset','document_format','data','format_version',format_version)),
       content
FROM ranked WHERE vector @@ query OR strpos(lower(title),lower($5))>0 OR strpos(lower(content),lower($5))>0
ORDER BY ts_rank_cd(vector,query) DESC,id LIMIT $6 OFFSET $7
