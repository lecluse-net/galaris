SELECT min(due) FROM (
    SELECT least(next_attempt_at, lease_expires_at - interval '15 seconds') AS due
    FROM public.work WHERE lease_owner=$1 AND deleted_at IS NULL
      AND (NOT paused OR (status='DISPATCH' AND data ? 'authorization_requests'))
      -- An already expired sent actor needs a free observer, not another
      -- expiry tick. The local task completion wakes the scheduler directly.
      AND (lease_token IS NULL OR lease_token<>ALL($2::uuid[]))
    UNION ALL
    SELECT (data->>'clarification_deadline')::timestamptz FROM public.work
    WHERE lease_owner=$1 AND status='PLAN' AND paused AND deleted_at IS NULL
      AND data ? 'native_clarification'
      AND pg_input_is_valid(data->>'clarification_deadline','timestamp with time zone')
    UNION ALL
    SELECT expires_at FROM public.service_action_authorizations
    WHERE status='pending' AND expires_at>now() AND context_key LIKE 'work:%'
) pending
