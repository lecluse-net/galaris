UPDATE public.service_action_authorizations r
SET status='executing',claimed_at=clock_timestamp(),notification_due_at=NULL
FROM public.runtime_run_grants g
WHERE r.id=$1 AND g.id=$2 AND r.runtime_grant_id=g.id AND r.context_key=g.context_key
  AND r.status='approved' AND r.claimed_at IS NULL AND r.decided_at IS NOT NULL
  AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())
  AND g.active AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp())
  AND (g.context_key NOT LIKE 'work:%' OR EXISTS (
      SELECT FROM public.work w JOIN public.work_attempts t ON t.work_id=w.id
      WHERE 'work:'||w.id::text=g.context_key AND t.id=g.attempt_key AND w.agent_id=g.agent_id
        AND w.status='EXEC' AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
        AND t.lease_token=w.lease_token AND w.lease_expires_at>clock_timestamp()
        AND t.status='CLAIMED' AND t.finished_at IS NULL
        AND w.lease_owner IS DISTINCT FROM 'rust-task-text' AND t.worker_id IS DISTINCT FROM 'rust-task-text'
        AND (r.decision_source<>'human' OR t.started_at>=r.decided_at)
        FOR SHARE OF w,t))
  AND (g.context_key NOT LIKE 'deep:%' OR EXISTS (
      SELECT FROM public.deep_sessions d JOIN public.deep_submissions s ON s.session_id=d.id
      WHERE s.id=g.run_key AND d.agent_id=g.agent_id AND s.state='running' AND NOT s.stop_requested
        AND s.lease_until>clock_timestamp() AND d.target#>'{metadata,rust_native_text}' IS DISTINCT FROM 'true'::jsonb
        FOR SHARE OF d,s))
