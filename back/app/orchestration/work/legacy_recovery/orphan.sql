UPDATE public.work w
SET status='ERROR',next_attempt_at=NULL,last_error=$2,feedback=$2,
    data=CASE WHEN jsonb_typeof(w.data)='object' THEN w.data-'pause_reasons' ELSE w.data END,
    revision=w.revision+1,updated_at=clock_timestamp()
WHERE w.id=$1 AND w.status='EXEC' AND w.deleted_at IS NULL
  AND NOT w.paused AND NOT w.cancel_requested
  AND w.lease_token IS NULL AND w.lease_owner IS NULL AND w.lease_expires_at IS NULL
  AND w.next_attempt_at IS NULL
  -- The native dispatcher, workflows and resumable drivers own their recovery.
  AND ($3 OR nullif(w.data->'_agent_run_checkpoint','null'::jsonb) IS NULL)
  AND NOT coalesce(w.data ?| ARRAY['workflow_operation','native_process_activity',
      'native_initial','native_legacy_dispatch','input_request'],false)
  AND NOT EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=w.id
      AND (a.worker_id !~ '^[^:]+:[0-9]+:[0-9a-f]{8}$' OR a.finished_at IS NULL))
  AND NOT EXISTS (SELECT FROM public.runtime_run_grants g
      WHERE g.context_key='work:'||w.id::text AND g.active)
  AND NOT EXISTS (SELECT FROM public.llm_inferences i
      WHERE i.status NOT IN ('completed','failed','stopped','interrupted')
      AND (i.authority#>>'{origin_claim,work_id}'=w.id::text
           OR i.request->>'work_id'=w.id::text OR i.authority->>'source_id'=w.id::text))
  AND ($3 OR jsonb_typeof(w.data->'_agent_run_identity')='object'
       OR w.data#>>'{_delivery_receipt,status}'='started'
       OR w.execution_result#>>'{failure,retry}' IN ('never','reconcile')
       OR EXISTS (
           SELECT FROM jsonb_array_elements_text(
               CASE WHEN jsonb_typeof(w.execution_result->'tools_used')='array'
                    THEN w.execution_result->'tools_used' ELSE '[]'::jsonb END
           ) AS used(tool)
           WHERE tool NOT IN ('approval','budget_guard','final_result','thinking')
       ))
RETURNING w.revision
