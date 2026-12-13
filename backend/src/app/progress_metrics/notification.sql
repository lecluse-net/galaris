SELECT 'work'::text AS kind,
       greatest(0,date_part('epoch',now()-min(w.updated_at))) AS oldest,
       count(*) FILTER (WHERE l.notification_state='UNKNOWN') AS uncertain
FROM public.conversation_work_links l
JOIN public.work w ON w.id=l.work_id
WHERE w.deleted_at IS NULL AND w.status IN ('SUCCESS','ERROR')
  AND l.notification_state NOT IN ('DELIVERED','SKIPPED')
UNION ALL
SELECT 'process'::text AS kind,
       greatest(0,date_part('epoch',now()-min(r.finished_at))) AS oldest,
       count(*) FILTER (WHERE l.notification_state='UNKNOWN') AS uncertain
FROM public.conversation_process_links l
JOIN public.process_runs r ON r.id=l.process_run_id
WHERE r.deleted_at IS NULL AND r.status IN ('success','error','cancelled')
  AND l.notification_state NOT IN ('DELIVERED','SKIPPED')
ORDER BY kind
