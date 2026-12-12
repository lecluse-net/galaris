WITH document_refs AS (
    SELECT r.* FROM (/* refs */) r JOIN public.documents d ON d.id=r.id
    WHERE r.node_kind='document' AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
), candidates AS MATERIALIZED (
    SELECT f.id,f.name,f.sha256,f.size_bytes,f.storage_key,f.media_type,
           coalesce(o.agent_id=$1,false) AS owned
    FROM public.files f LEFT JOIN public.file_owners o ON o.file_id=f.id
    WHERE f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
      AND ($2::uuid[] IS NULL OR f.id=ANY($2)) AND ($3::uuid IS NULL OR f.id>$3)
      AND ($4::text IS NULL OR strpos(lower(f.name),lower($4))>0)
      AND (o.agent_id=$1 OR EXISTS (
          SELECT FROM public.file_aliases a WHERE a.file_id=f.id
            AND a.uri LIKE ANY (ARRAY['document://%','data://%','chat://%','galaris://processes/runs/%'])))
    ORDER BY f.id LIMIT 501
), sources AS MATERIALIZED (
    SELECT c.id, a.uri, c.sha256 AS digest
    FROM candidates c JOIN public.file_aliases a ON a.file_id=c.id WHERE NOT c.owned
), proofs AS (
    SELECT source.id, coalesce(acl.can_write AND a.active AND
        source.uri='document://'||a.document_id::text||'/attachments/'||a.id::text, false) AS writable
    FROM sources source JOIN LATERAL (/* document */) p ON p.file_id=source.id AND p.decision=1
    LEFT JOIN public.document_attachments a ON a.id=source.id
    LEFT JOIN document_refs acl ON acl.id=a.document_id
    WHERE (source.uri LIKE 'document://%' OR source.uri LIKE 'data://%')
      AND (a.id IS NULL OR a.active)
    UNION ALL
    SELECT source.id,false FROM sources source
    JOIN LATERAL (/* chat */) p ON p.file_id=source.id WHERE source.uri LIKE 'chat://%'
    UNION ALL
    SELECT source.id,false FROM sources source
    JOIN LATERAL (/* process */) p ON p.file_id=source.id
    WHERE source.uri LIKE 'galaris://processes/runs/%/attachments/%'
)
SELECT c.*, c.owned OR p.id IS NOT NULL AS readable,
       c.owned OR coalesce(p.writable,false) AS can_rename,
       c.owned AND (SELECT count(*)=1 AND bool_and(a.uri='agent-file://'||$1::int::text||'/'||c.id::text)
                    FROM public.file_aliases a WHERE a.file_id=c.id) AS can_delete
FROM candidates c
LEFT JOIN (SELECT id,bool_or(writable) AS writable FROM proofs GROUP BY id) p USING(id)
ORDER BY c.id
