WITH document_refs AS MATERIALIZED (/* references */)
SELECT m.node_kind,m.source_managed,m.revision,d.document_format,
       coalesce(CASE m.node_kind
           WHEN 'attachment' THEN attachment.owner_agent_id=$1 OR attachment.owner_user_id=$3
           WHEN 'folder' THEN EXISTS (SELECT FROM public.document_tags t
               WHERE t.memory_item_id=m.id AND t.deleted_at IS NULL AND t.user_id=$3)
           WHEN 'document' THEN d.owner_agent_id=$1 OR d.owner_user_id=$3
           ELSE m.owner_agent_id=$1 END,false) AS owned,
       attachment.descriptor
FROM public.memory_items m
LEFT JOIN public.documents d ON d.id=m.id AND d.deleted_at IS NULL
LEFT JOIN LATERAL (
    SELECT parent.owner_agent_id,parent.owner_user_id,
           jsonb_build_object('document_id',parent.id,'attachment_id',a.id,'agent_id',parent.owner_agent_id,'sha256',f.sha256,'name',coalesce(f.name,manifest->>'name'),'media_type',manifest->>'media_type') AS descriptor
    FROM public.document_attachments a
    JOIN public.documents parent ON parent.id=a.document_id AND parent.deleted_at IS NULL
    JOIN document_refs ref ON ref.id=parent.id AND ref.node_kind='document' AND NOT ref.requires_source_check
    LEFT JOIN public.files f ON f.id=a.id AND f.deleted_at IS NULL AND f.purged_at IS NULL
    CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(parent.metadata->'document_attachments')='array'
        THEN parent.metadata->'document_attachments' ELSE '[]'::jsonb END) manifest
    WHERE a.active AND a.memory_item_id=m.id AND manifest->>'id'=a.id::text
    LIMIT 1
) attachment ON m.node_kind='attachment'
WHERE m.id=$2 AND m.deleted_at IS NULL
  AND (m.node_kind NOT IN ('document','attachment','folder') OR EXISTS (
      SELECT FROM document_refs ref WHERE ref.id=m.id AND ref.node_kind=m.node_kind AND NOT ref.requires_source_check))
  AND ((NOT (m.metadata ?| ARRAY['evidence_validator','source_evidence'])
         AND NOT EXISTS (SELECT FROM public.memory_sources marked WHERE marked.item_id=m.id
                         AND marked.metadata ?| ARRAY['evidence_validator','source_evidence']))
    OR EXISTS (
      SELECT FROM public.memory_sources source CROSS JOIN LATERAL (/* source */) proof
      WHERE source.item_id=m.id AND proof.decision=1))
