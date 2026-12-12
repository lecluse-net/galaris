SELECT w.id AS work_id, w.revision, w.label, w.objective, w.status::text AS status,
       w.paused, w.effort, w.forced_route, w.forced_effort, w.feedback, w.last_error,
       w.cost, w.attempt_count, w.agent_id,
       CASE WHEN a.id IS NOT NULL THEN trim(concat(a.first_name,' ',a.last_name)) END AS agent_name,
       a.code AS agent_code, a.agent_driver AS driver, w.created_at, w.updated_at
FROM public.work w
LEFT JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
WHERE w.deleted_at IS NULL AND ($1::integer IS NULL OR a.user_id=$1)
