WITH reasons AS (
    SELECT c.id, CASE
        WHEN w.deleted_at IS NOT NULL THEN 'LLM trace stopped because its work item was deleted.'
        WHEN w.status IN ('SUCCESS','ERROR') AND c.purpose='agent.exec' THEN
            'LLM trace stopped after its work item reached terminal status '||w.status||'.'
        WHEN d.state IN ('completed','failed','interrupted','cancelled','steered') THEN
            'LLM trace stopped after its Deep submission ended and its provider permit expired.'
        WHEN c.updated_at<=transaction_timestamp()-make_interval(secs=>$1::int) THEN
            'LLM trace stopped after no persisted activity for '||$1::int::text||' seconds.'
    END AS reason
    FROM public.llm_calls c
    LEFT JOIN public.work w ON w.id=c.work_id
    LEFT JOIN public.deep_submissions d ON d.id=c.deep_submission_id
    WHERE c.id=ANY($2) AND c.status='running' AND c.inference_attempt_id IS NULL
      AND ((coalesce(d.state,'') NOT IN ('completed','failed','interrupted','cancelled','steered')
             AND (w.deleted_at IS NOT NULL OR (w.status IN ('SUCCESS','ERROR') AND c.purpose='agent.exec')))
           OR NOT EXISTS (SELECT FROM public.llm_provider_permits p
                          WHERE p.call_id=c.id AND p.expires_at>clock_timestamp()))
)
UPDATE public.llm_calls c SET status='cancelled', completed_at=transaction_timestamp(),
    duration=greatest(0,extract(epoch FROM transaction_timestamp()-c.started_at)),
    updated_at=transaction_timestamp(),error=coalesce(c.error,r.reason)
FROM reasons r WHERE c.id=r.id AND r.reason IS NOT NULL RETURNING c.id
