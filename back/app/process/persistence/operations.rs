pub(in crate::app::process) const START: &str = "WITH grouped AS (
            SELECT r.status, count(*) AS total,
                   count(j.id) AS pending, min(j.created_at) AS oldest,
                   count(*) FILTER (WHERE r.status IN ('running','waiting','unknown','cancelling')
                       AND extract(epoch FROM now() - coalesce(r.updated_at,r.created_at)) >= $3::float8) AS stale,
                   count(*) FILTER (WHERE r.status='error' AND r.created_at >= now() - interval '24 hours') AS failed
              FROM public.process_runs r
              LEFT JOIN public.process_start_jobs j ON j.run_id=r.id AND j.status='pending'
             WHERE r.deleted_at IS NULL
               AND ($1::integer IS NULL OR r.launcher_agent_id IN (
                   SELECT id FROM public.agents WHERE user_id=$1 AND deleted_at IS NULL))
               AND ($2::integer IS NULL OR r.launcher_agent_id=$2)
             GROUP BY r.status
        )
        SELECT jsonb_build_object(
            'status_counts', coalesce(jsonb_object_agg(status,total),'{}'::jsonb),
            'pending_start_jobs', coalesce(sum(pending),0),
            'stale_active_runs', coalesce(sum(stale),0),
            'failed_last_24h', coalesce(sum(failed),0),
            'oldest_pending_job_seconds', CASE WHEN min(oldest) IS NOT NULL
                THEN greatest(0,extract(epoch FROM now() - min(oldest))) END,
            'checked_at', now()
        ) FROM grouped";
