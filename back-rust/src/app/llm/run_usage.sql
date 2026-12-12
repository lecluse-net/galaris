-- Accounting includes archived calls. Do not select prompts, outputs or arguments.
WITH evidence AS (
    SELECT c.*,
        CASE WHEN is_subscription THEN 'exact'
             WHEN NOT (cost >= 0 AND cost < 'Infinity'::float8 AND
                       inference_cost >= 0 AND inference_cost < 'Infinity'::float8) THEN 'unknown'
             WHEN usage#>>'{_galaris_cost,version}' = 'llm-cost/v1' THEN
                 CASE usage#>>'{_galaris_cost,source}' WHEN 'provider' THEN 'exact'
                      WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END
             WHEN NOT cost_estimated THEN 'exact'
             WHEN inference_cost > 0 THEN 'estimated'
             ELSE 'unknown' END AS quality
    FROM llm_calls c WHERE agent_run_id = $1
)
SELECT coalesce(bool_or($2::integer IS NOT NULL AND agent_id IS DISTINCT FROM $2),false),
    jsonb_build_object(
        'input_tokens',coalesce(sum(greatest(0,input_tokens)),0),
        'output_tokens',coalesce(sum(greatest(0,output_tokens)),0),
        'cache_read_tokens',coalesce(sum(greatest(0,cache_read_tokens)),0),
        'cache_write_tokens',coalesce(sum(greatest(0,cache_write_tokens)),0),
        'reasoning_tokens',coalesce(sum(greatest(0,reasoning_tokens)),0),
        'requests',count(*),
        'tool_calls',coalesce(sum(CASE WHEN jsonb_typeof(tool_calls)='array'
                                      THEN jsonb_array_length(tool_calls) ELSE 0 END),0),
        'cost',coalesce(sum(CASE WHEN cost < 'Infinity'::float8 THEN greatest(0,cost) ELSE 0 END),0),
        'inference_cost',coalesce(sum(CASE WHEN inference_cost < 'Infinity'::float8 THEN greatest(0,inference_cost) ELSE 0 END),0),
        'token_quality',CASE WHEN count(*)=0 THEN 'unknown' WHEN bool_and(lower(status)='completed')
                             THEN 'exact' ELSE 'partial' END,
        'cost_quality',CASE WHEN count(*)=0 OR bool_and(quality='unknown') THEN 'unknown'
                            WHEN bool_or(status='running' OR quality='unknown') THEN 'partial'
                            WHEN bool_or(quality='estimated') THEN 'estimated' ELSE 'exact' END
    )
FROM evidence
