SELECT w.id, w.parent_id, w.source_work_id, w.created_at,
       jsonb_build_object(
           'uri', 'galaris://work/'||w.id, 'selected', w.id=$2,
           'revision', w.revision, 'label', w.label, 'objective', w.objective,
           'status', w.status, 'paused', w.paused, 'feedback', w.feedback,
           'last_error', w.last_error, 'cost', w.cost, 'effort', w.effort,
           'forced_route', w.forced_route, 'forced_effort', w.forced_effort,
           'auto_approve', w.auto_approve, 'attempt_count', w.attempt_count,
           'consecutive_failures', w.consecutive_failures, 'cancel_requested', w.cancel_requested,
           'next_attempt_at', w.next_attempt_at, 'lease_expires_at', w.lease_expires_at,
           'goal_id', w.goal_id, 'requester_agent_id', w.requester_agent_id,
           'message_platform', w.message_platform, 'message_group_id', w.message_group_id,
           'created_at', w.created_at, 'updated_at', w.updated_at,
           'agent', CASE WHEN a.id IS NOT NULL THEN jsonb_build_object(
               'id', a.id, 'code', a.code, 'name', trim(concat(a.first_name,' ',a.last_name)),
               'driver', a.agent_driver) END,
           'messages', coalesce(w.messages,'[]'), 'data', coalesce(w.data,'{}'),
           'dispatch_result', w.dispatch_result, 'plan', w.plan, 'execution_result', w.execution_result
       ) AS payload
FROM public.work w
LEFT JOIN LATERAL (
    SELECT id, user_id, code, first_name, last_name, agent_driver
    FROM public.agents
    WHERE id=w.agent_id AND deleted_at IS NULL AND ($1::integer IS NULL OR user_id=$1)
    FOR SHARE
) a ON true
WHERE w.deleted_at IS NULL AND ($1::integer IS NULL OR a.user_id=$1)
  AND NOT w.id=ANY($3)
  AND (($4 AND w.id=ANY($5)) OR (NOT $4 AND (w.parent_id=ANY($5) OR w.source_work_id=ANY($5))))
ORDER BY w.created_at,w.id LIMIT $6
FOR SHARE OF w
