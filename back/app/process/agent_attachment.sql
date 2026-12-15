/* principals */
SELECT file.id AS file_id
FROM public.process_run_files attachment
JOIN public.process_runs r ON r.id = attachment.run_id AND r.deleted_at IS NULL AND r.engine_code = 'galaris'
JOIN public.files file ON file.id = attachment.file_id AND file.deleted_at IS NULL
    AND file.purged_at IS NULL AND file.backend = 'disk' AND file.sha256 = source.digest
LEFT JOIN public.process_definitions d ON d.id = r.process_id
/* sharing */
CROSS JOIN LATERAL (/* local delegation */) permission
WHERE attachment.uri = source.uri AND attachment.deleted_at IS NULL
  AND attachment.uri COLLATE "C" = 'galaris://processes/runs/' || r.id::text || '/attachments/' || file.id::text
  AND permission.unambiguous AND EXISTS (SELECT FROM principals)
  AND (permission.delegated OR (d.deleted_at IS NULL AND d.code IS NOT NULL AND /* read definition */
       AND EXISTS (SELECT FROM public.file_agent_access rights
                   WHERE rights.file_id=file.id AND rights.agent_id=$1 AND rights.in_process)))
