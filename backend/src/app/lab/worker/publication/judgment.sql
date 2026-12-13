-- Bind the detached identifiers to the locked run. A missing candidate or
-- campaign returns no row, rolling back publication and preserving the lease.
WITH target AS (
    SELECT c.id AS campaign_id,r.id AS result_id
    FROM public.lab_judgment_campaigns c
    JOIN public.lab_evaluation_run_cases r ON r.run_id=c.run_id
    WHERE c.run_id=$1 AND c.id=$2 AND r.id=$3
      AND c.deleted_at IS NULL AND r.deleted_at IS NULL
    FOR UPDATE OF c,r
), published AS (
    INSERT INTO public.lab_judgment_results
        (id,campaign_id,result_id,status,verdict,output,score_percent,cost,duration,error)
    SELECT gen_random_uuid(),t.campaign_id,t.result_id,$4::jsonb->>'judge_status',
           coalesce($4->>'verdict','inconclusive'),
           $5::jsonb || jsonb_build_object('_cost_accounting',$4->'judge_cost_accounting'),
           $6,$7,$8,$9
    FROM target t WHERE NOT EXISTS (
        SELECT FROM public.lab_judgment_results j WHERE j.campaign_id=t.campaign_id
          AND j.result_id=t.result_id AND j.deleted_at IS NULL
    )
    RETURNING result_id,verdict,score_percent,cost
), projected AS (
    UPDATE public.lab_evaluation_run_cases r
    SET judge_output=$5, score_percent=p.score_percent, verdict=p.verdict,
        score_details=r.score_details || $4, updated_at=now()
    FROM published p WHERE r.id=p.result_id
    RETURNING p.cost
)
UPDATE public.lab_evaluation_runs r
SET judged_cases=r.judged_cases+counted.n, judge_cost=r.judge_cost+counted.cost,
    cost=r.cost+counted.cost, lease_token=NULL, lease_expires_at=NULL, updated_at=now()
FROM (
    SELECT count(*)::integer AS n,coalesce(sum(cost),0) AS cost FROM projected
) counted
WHERE r.id=$1 AND EXISTS (SELECT FROM target)
RETURNING r.cancel_requested OR r.judged_cases>=r.completed_cases
