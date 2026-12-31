SELECT w.project_task_id,
       w.data->'execution_scope' AS execution_scope
FROM public.work w
JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
WHERE w.id=$1 AND w.deleted_at IS NULL AND a.user_id=$2
FOR SHARE OF w,a
