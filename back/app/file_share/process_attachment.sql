WITH principals AS (SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL)
SELECT file.id AS file_id
FROM public.process_run_files attachment
JOIN public.process_runs r ON r.id = attachment.run_id AND r.deleted_at IS NULL AND r.engine_code = 'galaris'
JOIN public.files file ON file.id = attachment.file_id AND file.deleted_at IS NULL
    AND file.purged_at IS NULL AND file.backend = 'disk' AND file.sha256 = source.digest
LEFT JOIN public.process_definitions d ON d.id = r.process_id
LEFT JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'
CROSS JOIN LATERAL (/* local delegation */) permission
WHERE attachment.uri = source.uri AND attachment.deleted_at IS NULL
  AND attachment.uri COLLATE "C" = 'galaris://processes/runs/' || r.id::text || '/attachments/' || file.id::text
  AND permission.unambiguous AND EXISTS (SELECT FROM principals)
  AND (permission.delegated OR (d.deleted_at IS NULL AND d.code IS NOT NULL AND EXISTS (
           SELECT FROM public.share_effective_access e WHERE e.share_id=c.id AND e.agent_id=$1
       )
       AND EXISTS (SELECT FROM public.file_agent_access rights
                   WHERE rights.file_id=file.id AND rights.agent_id=$1 AND rights.in_process)))
