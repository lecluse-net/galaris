-- Both principals must see each hit. Apply the ACL before ranking and paging.
SELECT jsonb_build_object(
  'uri','document://'||candidate.id,'name',candidate.title,'is_collection',false,
  'media_type',candidate.media_type,'size',candidate.size_bytes,'revision',candidate.revision,
  'checksum',candidate.content_hash,'modified_at',candidate.updated_at,
  'metadata',jsonb_build_object('document_format',candidate.document_format,'temporal',candidate.temporal)
), CASE WHEN $5 AND pos.body>0
        THEN substring(candidate.search_text FROM greatest(1,pos.body-100) FOR 400)
        ELSE '' END
FROM (
  SELECT d.*,s.global_access,s.group_access,false AS orphan_process
  FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
  WHERE s.deleted_at IS NULL AND s.resource_kind='document'
    AND ($1::uuid IS NULL OR d.id=$1) AND d.deleted_at IS NULL
    AND (d.document_format IN ('text','mindmap') OR position('.' in d.document_format)>0) AND d.provider_code='native' AND d.storage_kind IN ('text','file')
) candidate
CROSS JOIN LATERAL (/* live access */) acl
CROSS JOIN LATERAL (
  SELECT strpos(lower(candidate.title),lower($4)) AS title,
         strpos(lower(coalesce(candidate.filename,'')),lower($4)) AS filename,
         CASE WHEN $5 THEN strpos(lower(candidate.search_text),lower($4)) ELSE 0 END AS body
) pos
WHERE (acl.allowed OR (candidate.owner_agent_id=$3 AND $8::text IS NOT NULL AND starts_with(candidate.creation_key,$8)))
  AND (pos.title>0 OR pos.filename>0 OR pos.body>0)
ORDER BY (pos.title>0) DESC, (pos.filename>0) DESC, lower(candidate.title),candidate.id
LIMIT $6 OFFSET $7
