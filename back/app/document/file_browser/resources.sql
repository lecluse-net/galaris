WITH target AS (
    SELECT DISTINCT r.id AS requested,a.dataset_id AS alias_id
    FROM unnest(coalesce($1::uuid[],ARRAY[NULL::uuid])) r(id)
    LEFT JOIN public.dataset_aliases a ON $13::boolean AND a.legacy_document_id=r.id
)
SELECT coalesce(target.requested,d.id) AS requested,d.id,d.title,d.document_format AS format,d.format_version,d.media_type,d.revision,d.lock_version,
       d.size_bytes,d.content_hash,d.updated_at,d.temporal,d.deletion_protected,d.content_profile_version,
       d.metadata->>'document_path' AS folder,d.metadata->>'goal_document_kind' AS goal,
       CASE WHEN target.requested IS NOT NULL AND jsonb_typeof(d.metadata->'document_attachments')='array'
            THEN (SELECT jsonb_agg(entry ORDER BY position)
                  FROM jsonb_array_elements(d.metadata->'document_attachments') WITH ORDINALITY AS item(entry,position)
                  JOIN public.document_attachments a ON a.document_id=d.id AND a.active AND a.id::text=entry->>'id'
                  WHERE EXISTS (SELECT FROM public.file_context_access r
                       WHERE r.file_id=a.id AND r.in_document AND
                        ((acl.human_read AND r.user_id=$2) OR r.agent_id=ANY(acl.agent_ids)))) END AS attachments,
       acl.human_read,acl.agent_ids,
       acl.can_write, CASE WHEN $3::integer IS NOT NULL THEN coalesce(d.owner_agent_id=$3,false) ELSE acl.can_manage_owner END AS can_manage_owner,d.file_id,
       CASE WHEN $7 AND d.provider_code='native' AND octet_length(d.content)<=536870912 THEN d.content END AS content,d.provider_code,d.resource_id,
       ARRAY(SELECT source_ref::text FROM public.document_sources r WHERE r.document_id=d.id
             AND $8::text<>'' ORDER BY r.created_at,r.id) AS sources
FROM public.documents d
CROSS JOIN target
JOIN public.share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
CROSS JOIN LATERAL (
    SELECT d.id,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,d.read_only,
           s.global_access,s.group_access,false AS orphan_process
) candidate
CROSS JOIN LATERAL (/* live access */) acl
WHERE d.deleted_at IS NULL AND d.document_format NOT IN ('dataset','process') AND acl.allowed
  /* selected ids */
  AND (NOT ($9::boolean OR target.alias_id IS NOT NULL) OR d.document_format='data')
  AND strpos(lower(d.title),lower($8))>0 AND ($10::uuid IS NULL OR d.id>$10)
ORDER BY CASE WHEN NOT $9 THEN lower(d.title) END,d.id OFFSET $11 LIMIT $12
