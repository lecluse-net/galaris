-- The lease pins the run. Require the exact frozen model and case or
-- judgment target as well, including on each delayed physical retry.
SELECT r.requester_action, r.requester_agent_id
FROM public.lab_evaluation_runs r
JOIN public.lab_evaluation_datasets d ON d.id=r.dataset_id
WHERE r.id=$1 AND d.deleted_at IS NULL AND d.mechanism=$2
  AND CASE WHEN $3 THEN
    r.phase='judgment' AND EXISTS (
      SELECT FROM public.lab_judgment_campaigns j
      JOIN public.lab_evaluation_run_cases c ON c.run_id=j.run_id
      WHERE j.run_id=r.id AND j.deleted_at IS NULL AND c.deleted_at IS NULL
        AND j.status='running' AND j.judge_llm_id=$4
        AND j.configuration->'model'->>'binding'=$5
        AND $6='lab://run/'||r.id||'/judge/'||j.id||'/'||c.id||'/'||r.lease_token
    )
  ELSE
    r.phase='execution' AND CASE WHEN $7 THEN
        r.configuration_snapshot->'generation_llm_snapshot'->>'id'=$4::integer::text
        AND r.configuration_snapshot->'generation_llm_snapshot'->>'binding'=$5
      ELSE r.llm_id=$4 AND r.llm_snapshot->>'binding'=$5 END
    AND EXISTS (
      SELECT FROM jsonb_array_elements(r.case_snapshots) s(item)
      WHERE $6='lab://run/'||r.id||'/candidate/'||(item->>'id')||'/'||
                coalesce(item->>'repetition','1')||'/'||r.lease_token
    )
  END
FOR SHARE OF d
