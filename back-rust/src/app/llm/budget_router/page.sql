-- A single snapshot for the directory, page, charges and delegation flags.
WITH managed AS (
    SELECT DISTINCT m.user_id
    FROM team_users m JOIN agent_groups t ON t.id=m.team_id
    WHERE t.deleted_at IS NULL AND t.manager_user_id=$1 AND m.user_id<>$1
), eligible AS (
    SELECT u.id, coalesce(nullif(u.display_name,''), u.email) AS label,
           m.user_id IS NOT NULL AS manages
    FROM users u LEFT JOIN managed m ON m.user_id=u.id
    WHERE u.is_active AND CASE WHEN $2 THEN u.id=$1
        ELSE u.id<>$1 AND ($3 OR m.user_id IS NOT NULL) END
), page AS (
    SELECT * FROM eligible ORDER BY id LIMIT $4 OFFSET $5
), windows AS (
    SELECT p.*, w.period, w.starts, w.ends, w.ceiling, w.ordinal
    FROM page p LEFT JOIN llm_user_budgets b ON b.user_id=p.id
    CROSS JOIN LATERAL (
        SELECT CASE WHEN b.session_started_at <= now() AND now()<b.session_started_at + interval '5 hours'
                    THEN b.session_started_at END AS session_start,
               date_bin(interval '168 hours',now(),timestamptz '1970-01-05 00:00:00+00'
                   + make_interval(hours => coalesce(b.weekly_reset_hour,0))) AS week_start,
               date_trunc('month',now(),'UTC') AS month_start
    ) AS anchor
    CROSS JOIN LATERAL (VALUES
        (1,'session',session_start,session_start+interval '5 hours',b.session_limit),
        (2,'weekly',week_start,week_start+interval '168 hours',b.weekly_limit),
        (3,'monthly',month_start,((month_start AT TIME ZONE 'UTC')+interval '1 month') AT TIME ZONE 'UTC',b.monthly_limit)
    ) AS w(ordinal,period,starts,ends,ceiling)
), totals AS (
    SELECT w.*,
        coalesce((SELECT sum(greatest(c.cost,c.inference_cost)) FROM llm_calls c
            WHERE c.user_id=w.id AND c.started_at>=w.starts AND c.started_at<w.ends),0)::numeric(24,6) AS spent,
        coalesce((SELECT sum(g.amount) FROM llm_credit_grants g
            WHERE g.user_id=w.id AND g.period=w.period AND g.window_start=w.starts),0) AS granted
    FROM windows w
), envelopes AS (
    SELECT id, jsonb_agg(jsonb_build_object(
        'period',period,
        'starts_at',replace(to_char(starts AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),'.000000Z','Z'),
        'resets_at',replace(to_char(ends AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),'.000000Z','Z'),
        'limit',ceiling::text,'spent',spent::text,'granted',CASE WHEN starts IS NULL THEN '0.000000' ELSE granted::text END,
        'exhausted',ceiling IS NOT NULL AND spent>=ceiling+granted
    ) ORDER BY ordinal) AS data FROM totals GROUP BY id
)
SELECT (SELECT count(*) FROM eligible),
       coalesce(jsonb_agg(jsonb_build_object(
           'user_id',p.id, 'label',p.label, 'envelopes',e.data,
           'requests', CASE WHEN $2 OR p.manages THEN coalesce((
               SELECT jsonb_agg(r) FROM (
                   SELECT id,period,amount::text,status FROM llm_credit_requests
                   WHERE user_id=p.id ORDER BY created_at DESC,id LIMIT 25
               ) r
           ), '[]'::jsonb) ELSE '[]'::jsonb END
       ) || CASE WHEN $2 THEN '{}'::jsonb ELSE jsonb_build_object(
           'can_configure',$3 OR p.manages, 'can_manage_credits',p.manages
       ) END ORDER BY p.id), '[]'::jsonb)
FROM page p JOIN envelopes e ON e.id=p.id
