WITH candidates AS MATERIALIZED (
    SELECT f.id,f.name,f.sha256,f.size_bytes,f.storage_key,f.media_type,
           coalesce(o.agent_id=$1 AND access.file_id IS NOT NULL,false) AS owned,
           coalesce(access.via_task OR access.via_document,false) AS shared,
           access.via_chat, access.via_document
    FROM public.files f LEFT JOIN public.file_owners o ON o.file_id=f.id
    LEFT JOIN public.file_agent_access access ON access.file_id=f.id AND access.agent_id=$1
    WHERE f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
      AND ($2::uuid[] IS NULL OR f.id=ANY($2)) AND ($3::uuid IS NULL OR f.id>$3)
      AND ($4::text IS NULL OR strpos(lower(f.name),lower($4))>0)
      AND ((access.file_id IS NOT NULL AND
            (o.agent_id=$1 OR access.via_task OR access.via_document OR access.via_chat))
          OR EXISTS (SELECT FROM public.file_aliases a WHERE a.file_id=f.id
                     AND a.uri LIKE 'galaris://processes/runs/%/attachments/%'))
    ORDER BY f.id LIMIT 501
), sources AS MATERIALIZED (
    SELECT c.id, a.uri, c.sha256 AS digest
    FROM candidates c JOIN public.file_aliases a ON a.file_id=c.id
    WHERE NOT c.owned AND NOT c.shared AND
        ((c.via_chat AND a.uri LIKE 'chat://%') OR a.uri LIKE 'galaris://processes/runs/%/attachments/%')
), proofs AS (
    SELECT source.id FROM sources source
    JOIN LATERAL (/* chat */) p ON p.file_id=source.id WHERE source.uri LIKE 'chat://%'
    UNION ALL
    SELECT source.id FROM sources source
    JOIN LATERAL (/* process */) p ON p.file_id=source.id
    WHERE source.uri LIKE 'galaris://processes/runs/%/attachments/%'
)
SELECT c.*, c.owned OR c.shared OR EXISTS(SELECT FROM proofs p WHERE p.id=c.id) AS readable,
       CASE WHEN $5 THEN c.owned OR (coalesce(c.via_document,false) AND EXISTS (
           SELECT FROM public.document_attachments a
           JOIN public.documents d ON d.id=a.document_id AND d.deleted_at IS NULL AND NOT d.read_only
           JOIN public.share_effective_access e ON e.share_id=d.share_id AND e.agent_id=$1 AND e.can_write
           JOIN public.file_aliases x ON x.file_id=a.id AND x.uri='document://'||d.id||'/attachments/'||a.id
           WHERE a.id=c.id AND a.active AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
             AND d.metadata->'document_attachments' @> jsonb_build_array(jsonb_build_object('id',a.id))
       )) ELSE false END AS can_rename,
       CASE WHEN $5 THEN c.owned AND (SELECT count(*)=1 AND bool_and(a.uri='agent-file://'||$1::int::text||'/'||c.id::text)
                    FROM public.file_aliases a WHERE a.file_id=c.id) ELSE false END AS can_delete
FROM candidates c ORDER BY c.id
