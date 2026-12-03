-- The calling statement supplies selected(user_id, label, include_requests)
-- and a single observation instant in $2. Admission is a separate, locked
-- workflow. Browser reads also report policy-free and exhausted-zero windows.
, budget_ranges AS MATERIALIZED (
    SELECT a.user_id, b.session_limit, b.weekly_limit, b.monthly_limit,
           CASE WHEN instant >= b.session_started_at
                  AND instant < b.session_started_at + interval '5 hours'
                THEN b.session_started_at END AS session_start,
           date_bin('7 days', instant, timestamptz '1970-01-05 00:00:00+00'
                    + make_interval(hours => coalesce(b.weekly_reset_hour, 0))) AS week_start,
           date_trunc('month', instant AT TIME ZONE 'UTC') AS utc_month
    FROM selected a
    LEFT JOIN public.llm_user_budgets b USING (user_id)
    CROSS JOIN (SELECT $2::text::timestamptz AS instant) t
), budget_windows AS (
    SELECT r.user_id, w.* FROM budget_ranges r
    CROSS JOIN LATERAL (VALUES
        (1, 'session', r.session_start, r.session_start + interval '5 hours', r.session_limit),
        (2, 'weekly', r.week_start, r.week_start + interval '168 hours', r.weekly_limit),
        (3, 'monthly', r.utc_month AT TIME ZONE 'UTC',
             (r.utc_month + interval '1 month') AT TIME ZONE 'UTC', r.monthly_limit)
    ) AS w(ordinal, period, starts_at, resets_at, budget_limit)
), account_envelopes AS (
    SELECT w.user_id, jsonb_agg(jsonb_build_object(
        'period', w.period, 'starts_at', starts.rfc3339, 'resets_at', resets.rfc3339,
        'limit', w.budget_limit::text, 'spent', spending.amount::text,
        'granted', CASE WHEN w.starts_at IS NULL THEN (0::numeric(24,6))::text ELSE grants.amount::text END,
        'exhausted', w.budget_limit IS NOT NULL AND spending.amount >= w.budget_limit + grants.amount
    ) ORDER BY w.ordinal) AS envelopes
    FROM budget_windows w
    CROSS JOIN LATERAL (
        SELECT coalesce(sum(greatest(c.cost, c.inference_cost)), 0)::numeric(24,6) AS amount
        FROM public.llm_calls c
        WHERE c.user_id = w.user_id AND c.started_at >= w.starts_at AND c.started_at < w.resets_at
    ) spending
    CROSS JOIN LATERAL (
        SELECT coalesce(sum(g.amount), 0) AS amount
        FROM public.llm_credit_grants g
        WHERE g.user_id = w.user_id AND g.period = w.period AND g.window_start = w.starts_at
    ) grants
    CROSS JOIN LATERAL (
        SELECT to_char(w.starts_at AT TIME ZONE 'UTC', CASE
            WHEN mod(extract(microseconds FROM w.starts_at), 1000000) = 0 THEN 'YYYY-MM-DD"T"HH24:MI:SS"Z"'
            ELSE 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"' END) AS rfc3339
    ) starts
    CROSS JOIN LATERAL (
        SELECT to_char(w.resets_at AT TIME ZONE 'UTC', CASE
            WHEN mod(extract(microseconds FROM w.resets_at), 1000000) = 0 THEN 'YYYY-MM-DD"T"HH24:MI:SS"Z"'
            ELSE 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"' END) AS rfc3339
    ) resets
    GROUP BY w.user_id
), account_json AS (
    SELECT a.*, jsonb_build_object(
        'user_id', a.user_id, 'label', a.label, 'envelopes', e.envelopes,
        'requests', coalesce(requests.items, '[]'::jsonb)
    ) AS account
    FROM selected a JOIN account_envelopes e USING (user_id)
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(jsonb_build_object(
            'id', r.id, 'period', r.period, 'amount', r.amount::text, 'status', r.status
        ) ORDER BY r.created_at DESC, r.id DESC) AS items
        FROM (
            SELECT id, period, amount, status, created_at FROM public.llm_credit_requests
            WHERE a.include_requests AND user_id = a.user_id
            ORDER BY created_at DESC, id DESC LIMIT 25
        ) r
    ) requests ON a.include_requests
)
