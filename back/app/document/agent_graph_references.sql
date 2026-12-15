WITH RECURSIVE readable_documents AS MATERIALIZED (
    SELECT candidate.id, candidate.topic_id, acl.can_write,
           (source_proof.decision = 2) AS requires_source_check
    FROM (
        SELECT d.id, d.topic_id, d.document_format, d.owner_agent_id, d.owner_user_id, d.share_id,
               d.read_only, s.global_access, s.group_access,
               d.metadata ?| ARRAY['evidence_validator', 'source_evidence'] AS evidence_marked,
               d.document_format = 'process'
                 AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id = d.owner_agent_id AND a.deleted_at IS NULL)
                 AND NOT EXISTS (SELECT FROM public.users u WHERE u.id = d.owner_user_id AND u.is_active) AS orphan_process
        FROM public.documents d
        JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
        WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL
    ) candidate
    JOIN LATERAL (/* exact agent ACL */) acl ON acl.allowed
    JOIN LATERAL (SELECT (/* source decision */ 1) AS decision) source_proof
      ON source_proof.decision > 0
), folders AS (
    SELECT tag.id, tag.parent_id, tag.memory_item_id, d.requires_source_check
    FROM public.document_tags tag
    JOIN public.document_tag_assignments assignment ON assignment.tag_id = tag.id
    JOIN readable_documents d ON d.id = assignment.document_id
    WHERE tag.deleted_at IS NULL
    UNION
    SELECT parent.id, parent.parent_id, parent.memory_item_id, f.requires_source_check
    FROM public.document_tags parent
    JOIN folders f ON f.parent_id = parent.id
    WHERE parent.deleted_at IS NULL
)
SELECT id, 'document'::text AS node_kind, can_write, topic_id, requires_source_check
FROM readable_documents
UNION ALL
SELECT a.memory_item_id, 'attachment', false, NULL::uuid, bool_and(d.requires_source_check)
FROM public.document_attachments a JOIN readable_documents d ON d.id = a.document_id
WHERE a.active AND a.memory_item_id IS NOT NULL
  AND (NOT EXISTS (SELECT FROM public.files f WHERE f.id=a.id)
       OR EXISTS (SELECT FROM public.file_agent_access rights
                  WHERE rights.agent_id=$1 AND rights.file_id=a.id AND rights.in_document))
GROUP BY a.memory_item_id
UNION ALL
SELECT memory_item_id, 'folder', false, NULL::uuid, bool_and(requires_source_check)
FROM folders WHERE memory_item_id IS NOT NULL
GROUP BY memory_item_id
