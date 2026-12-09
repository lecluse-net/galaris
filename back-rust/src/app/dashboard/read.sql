-- NULL owner is the explicitly authorized global scope. Keep every projection
-- (even the list of months) within the same snapshot and agent scope.
WITH agents AS MATERIALIZED (
    SELECT id, first_name, last_name, job_title, avatar IS NOT NULL AS has_avatar
    FROM public.agents
    WHERE deleted_at IS NULL AND ($1::integer IS NULL OR user_id = $1)
),
visible_works AS NOT MATERIALIZED (
    SELECT created_at, agent_id, status, data
    FROM public.work w
    WHERE w.deleted_at IS NULL AND ($1 IS NULL OR w.agent_id IN (SELECT id FROM agents))
),
visible_calls AS NOT MATERIALIZED (
    -- Calls are physical audit records, not the current configurable model or price.
    -- Only an unattributed call can inherit the agent of its linked work.
    SELECT c.*, coalesce(c.agent_id, w.agent_id) AS report_agent_id
    FROM public.llm_calls c
    LEFT JOIN public.work w ON c.agent_id IS NULL AND w.id = c.work_id AND w.deleted_at IS NULL
    WHERE $1 IS NULL OR coalesce(c.agent_id, w.agent_id) IN (SELECT id FROM agents)
),
work_counts AS (
    SELECT created_at >= $3 AS current, agent_id,
           count(*) AS work_items,
           count(*) FILTER (WHERE status = 'SUCCESS' AND data->>'objective_blocker' IS NULL) AS successes,
           count(*) FILTER (WHERE status = 'ERROR'
               AND (data @> '{"plan_skipped":true}') IS NOT TRUE) AS errors
    FROM visible_works
    WHERE created_at >= $2 AND created_at < $4
    GROUP BY 1, 2
),
period_calls AS MATERIALIZED (
    SELECT started_at, report_agent_id, llm_id, provider_name, effective_model,
           requested_model, input_tokens, output_tokens, total_tokens, cost, inference_cost,
           status <> 'running' AS finished, duration, status = 'error' OR error IS NOT NULL AS failed
    FROM visible_calls
    WHERE started_at >= $2 AND started_at < $4
),
call_counts AS (
    SELECT started_at >= $3 AS current, report_agent_id,
           count(*) AS calls, count(*) FILTER (WHERE failed) AS errors,
           sum(total_tokens) AS tokens, sum(cost) AS cost, sum(inference_cost) AS inference_cost,
           sum(duration) FILTER (WHERE finished) AS duration,
           count(*) FILTER (WHERE finished) AS finished
    FROM period_calls
    GROUP BY 1, 2
),
periods(current) AS (VALUES (true), (false)),
headlines AS (
    SELECT periods.current,
           coalesce(w.work_items, 0) AS work_items,
           coalesce(w.successes, 0) AS successful_work_items,
           coalesce(w.errors, 0) AS work_errors,
           coalesce(c.calls, 0) AS llm_calls,
           coalesce(c.errors, 0) AS llm_errors,
           coalesce(w.errors, 0) + coalesce(c.errors, 0) AS incidents,
           coalesce(c.tokens, 0) AS tokens,
           coalesce(c.cost, 0) AS cost,
           coalesce(c.inference_cost, 0) AS inference_cost,
           coalesce(c.duration / nullif(c.finished, 0), 0) AS average_llm_duration,
           coalesce(100.0 * w.successes / nullif(w.work_items, 0), 0)::float8 AS work_success_rate,
           coalesce(100.0 * (c.calls - c.errors) / nullif(c.calls, 0), 0)::float8 AS llm_success_rate
    FROM periods
    LEFT JOIN (
        SELECT current, sum(work_items)::bigint AS work_items, sum(successes)::bigint AS successes,
               sum(errors)::bigint AS errors
        FROM work_counts GROUP BY current
    ) w USING (current)
    LEFT JOIN (
        SELECT current, sum(calls)::bigint AS calls, sum(errors)::bigint AS errors,
               sum(tokens)::bigint AS tokens, sum(cost) AS cost, sum(inference_cost) AS inference_cost,
               sum(duration) AS duration, sum(finished)::bigint AS finished
        FROM call_counts GROUP BY current
    ) c USING (current)
),
model_calls AS (
    SELECT timezone($5, c.started_at)::date AS date, c.llm_id,
           coalesce(nullif(m.label, ''), nullif(c.effective_model, ''),
                    nullif(c.requested_model, ''), 'Unknown model') AS llm_label,
           coalesce(nullif(p.name, ''), nullif(c.provider_name, ''), '') AS provider_name,
           c.failed, c.input_tokens, c.output_tokens, c.total_tokens, c.cost, c.inference_cost
    FROM period_calls c
    LEFT JOIN public.llms m ON m.id = c.llm_id AND m.deleted_at IS NULL
    LEFT JOIN public.llm_providers p ON p.id = m.llm_provider_id AND p.deleted_at IS NULL
    WHERE c.started_at >= $3
),
daily AS (
    SELECT date, coalesce('llm:' || llm_id, 'model:' || provider_name || ':' || llm_label) AS llm_key,
           llm_label, provider_name, count(*) AS calls, count(*) FILTER (WHERE failed) AS errors,
           sum(input_tokens) AS input_tokens, sum(output_tokens) AS output_tokens,
           sum(total_tokens) AS tokens, sum(cost) AS cost, sum(inference_cost) AS inference_cost
    FROM model_calls GROUP BY date, llm_id, llm_label, provider_name
),
agent_usage AS (
    SELECT a.id AS agent_id, a.first_name, a.last_name,
           btrim(a.first_name || ' ' || a.last_name,
                 U&'\0009\000a\000b\000c\000d\001c\001d\001e\001f\0020\0085\00a0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200a\2028\2029\202f\205f\3000')
                 AS agent_name,
           a.job_title, a.has_avatar, coalesce(w.work_items, 0) AS work_items,
           coalesce(w.successes, 0) AS successful_work_items, coalesce(w.errors, 0) AS work_errors,
           coalesce(c.calls, 0) AS llm_calls, coalesce(c.errors, 0) AS llm_errors,
           coalesce(w.errors, 0) + coalesce(c.errors, 0) AS incidents,
           coalesce(c.tokens, 0) AS tokens, coalesce(c.cost, 0) AS cost,
           coalesce(c.duration / nullif(c.finished, 0), 0) AS average_llm_duration,
           coalesce(100.0 * w.successes / nullif(w.work_items, 0), 0)::float8 AS work_success_rate
    FROM agents a
    LEFT JOIN work_counts w ON w.current AND w.agent_id = a.id
    LEFT JOIN call_counts c ON c.current AND c.report_agent_id = a.id
),
months AS (
    SELECT to_char(timezone($5, created_at), 'YYYY-MM') AS month FROM visible_works
    UNION
    SELECT to_char(timezone($5, started_at), 'YYYY-MM') FROM visible_calls
    UNION
    SELECT $6::text
    UNION
    SELECT $7::text
)
SELECT jsonb_build_object(
    'month', $6::text,
    'available_months', (SELECT jsonb_agg(month ORDER BY month COLLATE "C" DESC) FROM months),
    'totals', (SELECT to_jsonb(h) - 'current' FROM headlines h WHERE current),
    'previous_totals', (SELECT to_jsonb(h) - 'current' FROM headlines h WHERE NOT current),
    'daily_usage', coalesce(
        (SELECT jsonb_agg(d ORDER BY d.date, d.llm_label) FROM daily d), '[]'::jsonb
    ),
    'agents', coalesce(
        (SELECT jsonb_agg(to_jsonb(a) - 'first_name' - 'last_name'
                         ORDER BY a.work_items DESC, a.llm_calls DESC, a.first_name, a.last_name)
         FROM agent_usage a), '[]'::jsonb
    )
)
