-- The caller holds the failed Work lock and has checked the expected revision.
-- The live and archived checkpoints may both describe the last turn.
WITH latest AS (
    SELECT p.id, p.data, w.data->'_agent_run_checkpoint' AS live
    FROM public.work w
    LEFT JOIN public.work_attempts p ON p.work_id=w.id AND p.attempt_number=w.attempt_count
    WHERE w.id=$1
), journals AS (
    -- Historical internal checkpoints omit the array before the first tool.
    SELECT CASE WHEN effects IS NULL AND proof->>'driver_code'='internal'
                    AND proof#>>'{data,version}' IN ('1','2','3','4','5')
                THEN '[]'::jsonb ELSE effects END AS effects
    FROM latest, LATERAL (VALUES
        (live, live#>'{data,effects}'),
        (data->'agent_checkpoint', data#>'{agent_checkpoint,data,effects}'),
        (data->'native_tools', data#>'{native_tools,effects}')
    ) AS journal(proof,effects)
    WHERE proof NOT IN ('null'::jsonb, '{}'::jsonb)
), effects AS (
    SELECT effect
    FROM journals, LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(effects)='array' THEN effects ELSE '[null]'::jsonb END
    ) AS items(effect)
)
UPDATE public.work w SET status='CREATE',lease_owner=$2,next_attempt_at=NULL,
    consecutive_failures=0,dispatch_result=NULL,execution_result=NULL,last_error=NULL,
    feedback=NULL,data=COALESCE(data,'{}'::jsonb) - ARRAY[
        'organization','objective_blocker','_agent_run_identity','_agent_run_checkpoint',
        'native_dispatch_wait','native_dispatch_handoff_failure','native_initial','native_retry']
        || jsonb_build_object('native_dispatch_number',attempt_count+1)
WHERE w.id=$1 AND NOT w.paused AND NOT w.cancel_requested
    AND w.lease_token IS NULL AND w.lease_expires_at IS NULL
    AND (w.lease_owner IS NULL OR w.lease_owner=$2)
    AND NOT EXISTS (SELECT FROM public.conversation_work_links WHERE work_id=w.id)
    AND NOT EXISTS (SELECT FROM public.service_work_mcp_receipts WHERE work_id=w.id AND NOT acknowledged)
    AND NOT EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=w.id AND
        (p.attempt_number>w.attempt_count OR p.status='CLAIMED'
         OR p.data ? 'native_pending_effect'
         OR (p.attempt_number=w.attempt_count AND
             (p.finished_at IS NULL OR p.data ?| ARRAY['native_wait','native_mutations',
                'native_children','native_external','native_restore_from']))))
    -- Reads and refused operations have no write to duplicate. An unknown
    -- outcome cannot be inferred from a missing continuation transcript.
    AND NOT EXISTS (SELECT FROM effects WHERE NOT COALESCE(
        COALESCE(effect->>'policy',effect->>'effect_policy')='read'
        OR effect->'rejected'='true'::jsonb OR effect->>'outcome'='rejected'
        OR effect->>'status'='rejected',false))
    AND NOT EXISTS (SELECT FROM public.llm_calls c WHERE c.work_id=w.id AND
        (c.status='running' OR (c.work_attempt_id=(SELECT id FROM latest)
         AND c.purpose='agent.exec' AND (
            (c.finish_reason IN ('tool_use','pause_turn') AND c.tool_calls='[]'::jsonb)
            OR EXISTS (
                SELECT FROM jsonb_array_elements(c.tool_calls) AS calls(tool)
                WHERE NOT EXISTS (SELECT FROM effects
                    WHERE tool->>'id' IN (effect->>'operation_id',effect->>'tool_call_id')
                      AND tool->>'name'=effect->>'tool_name')
            )
         ))))
RETURNING w.ai
