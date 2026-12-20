WITH totals AS (
    SELECT count(*)::integer AS completed, count(score_percent) AS scored,
           count(*) FILTER (WHERE error <> '') AS errors,
           avg(score_percent) AS score, avg(structured_score_percent) AS structured_score
    FROM public.lab_evaluation_run_cases
    WHERE run_id=$1 AND deleted_at IS NULL
), finished AS (
    UPDATE public.lab_evaluation_runs r
    SET completed_cases=t.completed, score_percent=t.score,
        structured_score_percent=t.structured_score,
        stop_reason=coalesce($2,r.stop_reason),
        cancel_requested=r.cancel_requested OR coalesce($2='authorization_revoked',false),
        status=CASE
            WHEN r.cancel_requested OR $2='authorization_revoked' THEN 'cancelled'
            WHEN coalesce($2,r.stop_reason)='budget_exhausted' THEN 'partial'
            WHEN t.completed>0 AND t.errors=t.completed THEN 'failed'
            WHEN t.errors>0 OR t.completed<r.total_cases OR t.scored<t.completed THEN 'partial'
            ELSE 'completed'
        END,
        phase='finished', finished_at=clock_timestamp(), updated_at=now(),
        lease_token=NULL, lease_expires_at=NULL
    FROM totals t
    WHERE r.id=$1 AND r.status IN ('queued','running') AND r.deleted_at IS NULL
    RETURNING r.status,r.finished_at
)
UPDATE public.lab_judgment_campaigns c
SET status=f.status, finished_at=f.finished_at, updated_at=now()
FROM finished f
WHERE c.id=(
    SELECT id FROM public.lab_judgment_campaigns
    WHERE run_id=$1 AND deleted_at IS NULL ORDER BY sequence DESC LIMIT 1
) AND c.status IN ('queued','running')
