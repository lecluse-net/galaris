-- Check the frozen identity even if deleting the original case nulled its FK.
WITH candidate AS (
    SELECT coalesce(($3::jsonb->>'repetition')::integer,1) AS repetition
), published AS (
    INSERT INTO public.lab_evaluation_run_cases
        (id,run_id,case_id,repetition,case_snapshot,actual_output,score_details,judge_output,
         score_percent,structured_score_percent,cost,duration,error)
    SELECT gen_random_uuid(),$1,$2,c.repetition,$3,$4,$5,$6,$7,$8,$9,$10,$11
    FROM candidate c WHERE NOT EXISTS (
        SELECT FROM public.lab_evaluation_run_cases e
        WHERE e.run_id=$1 AND e.case_snapshot->>'id'=$2::uuid::text
          AND e.repetition=c.repetition AND e.deleted_at IS NULL
    )
    RETURNING cost
), delta AS (
    SELECT count(*)::integer AS n,coalesce(sum(cost),0) AS cost FROM published
)
UPDATE public.lab_evaluation_runs r
SET completed_cases=r.completed_cases+d.n, candidate_cost=r.candidate_cost+d.cost,
    cost=r.cost+d.cost, lease_token=NULL, lease_expires_at=NULL, updated_at=now(),
    phase=CASE WHEN r.completed_cases+d.n>=r.total_cases THEN 'judgment' ELSE r.phase END
FROM delta d WHERE r.id=$1
RETURNING r.cancel_requested
