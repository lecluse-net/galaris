-- $1: account under the budget advisory lock, $2: admission time after locking.
WITH policy AS (
    SELECT *,
        CASE WHEN $2::text::timestamptz >= session_started_at
              AND $2::text::timestamptz < session_started_at + interval '5 hours'
             THEN session_started_at END AS session_start,
        date_bin('7 days', $2::text::timestamptz,
            timestamptz '1970-01-05 00:00:00+00' + make_interval(hours => weekly_reset_hour)) AS week_start,
        date_trunc('month', $2::text::timestamptz AT TIME ZONE 'UTC') AS utc_month
    FROM public.llm_user_budgets WHERE user_id = $1
), windows AS (
    SELECT 1 AS ordinal, 'session' AS period, session_start AS starts_at,
           session_start + interval '5 hours' AS resets_at, session_limit AS amount FROM policy
    UNION ALL
    SELECT 2, 'weekly', week_start, week_start + interval '168 hours', weekly_limit FROM policy
    UNION ALL
    SELECT 3, 'monthly', utc_month AT TIME ZONE 'UTC',
           (utc_month + interval '1 month') AT TIME ZONE 'UTC', monthly_limit FROM policy
), spending AS (
    SELECT w.ordinal, coalesce(sum(greatest(c.cost, c.inference_cost)), 0)::numeric(24,6) AS spent
    FROM windows w LEFT JOIN public.llm_calls c
      ON c.user_id = $1 AND c.started_at >= w.starts_at AND c.started_at < w.resets_at
    WHERE w.amount IS NOT NULL GROUP BY w.ordinal
), grants AS (
    SELECT w.ordinal, coalesce(sum(g.amount), 0) AS granted
    FROM windows w LEFT JOIN public.llm_credit_grants g
      ON g.user_id = $1 AND g.period = w.period AND g.window_start = w.starts_at
    WHERE w.amount IS NOT NULL GROUP BY w.ordinal
)
SELECT coalesce(jsonb_agg(jsonb_build_object('period', w.period, 'starts_at', w.starts_at,
    'resets_at', w.resets_at, 'limit', w.amount::text, 'spent', s.spent::text,
    'granted', g.granted::text, 'exhausted', true) ORDER BY w.ordinal), '[]'::jsonb)
FROM windows w JOIN spending s USING (ordinal) JOIN grants g USING (ordinal)
WHERE s.spent >= w.amount + g.granted
