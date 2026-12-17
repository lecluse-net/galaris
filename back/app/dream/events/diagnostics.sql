-- Ordered percentiles are deliberately outside the routine history request.
-- Compute both grains from the same rows, never from averages of percentiles.
WITH {active}, classified AS (
    SELECT d.priority,d.rule_key,d.action,e.event_type,e.source,
        d.status,d.attempts,d.lease_expirations,d.reason,d.available_at,
        CASE WHEN d.status IN ('pending','retry') THEN
            CASE WHEN NOT {eligible} THEN 'suspended'
                WHEN d.available_at>statement_timestamp() THEN 'scheduled'
                ELSE 'ready' END
        END AS waiting,
        d.status='success' AND d.updated_at>=statement_timestamp()-interval '5 minutes' AS recent,
        CASE WHEN d.status IN ('success','skipped')
            AND d.updated_at>=statement_timestamp()-interval '24 hours'
            THEN round(extract(epoch FROM d.updated_at-d.created_at)*1000)::bigint END AS delay_ms
    FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
), stats AS (
    SELECT priority,level,rule_key,action,event_type,source,grouping(rule_key) AS summary,
        count(status) AS total,
        count(*) FILTER (WHERE waiting='ready') AS ready,
        count(*) FILTER (WHERE waiting='scheduled') AS scheduled,
        count(*) FILTER (WHERE waiting='suspended') AS suspended,
        floor(extract(epoch FROM statement_timestamp() -
            min(available_at) FILTER (WHERE waiting='ready'))) AS oldest_ready_seconds,
        count(*) FILTER (WHERE status='running') AS running,
        count(*) FILTER (WHERE status='error') AS errors,
        count(*) FILTER (WHERE attempts>1) AS retried,
        coalesce(sum(lease_expirations),0) AS lease_expirations,
        count(*) FILTER (WHERE recent) AS completed_5m,
        count(delay_ms) AS finished_24h,
        count(delay_ms) FILTER (WHERE status='skipped') AS skipped_24h,
        count(delay_ms) FILTER (WHERE reason='coalesced') AS coalesced_24h,
        percentile_disc(ARRAY[0.5,0.95]) WITHIN GROUP (ORDER BY delay_ms) AS delays
    FROM (VALUES (1,'high'),(2,'normal'),(3,'low')) levels(priority,level)
    LEFT JOIN classified USING(priority)
    GROUP BY priority,level,GROUPING SETS ((rule_key,action,event_type,source),())
), results AS (
    SELECT priority,level,rule_key,action,event_type,source,summary,
        to_jsonb(stats) - ARRAY['priority','level','rule_key','action','event_type','source','summary','delays']
        || jsonb_build_object('p50_ms',delays[1],'p95_ms',delays[2]) AS metrics
    FROM stats WHERE summary=1 OR rule_key IS NOT NULL
)
SELECT jsonb_build_object(
    'measured_at',statement_timestamp(),
    'storage_bytes',jsonb_build_object(
        'occurrences',pg_total_relation_size('public.dream_event_occurrences'),
        'deliveries',pg_total_relation_size('public.dream_event_deliveries'),
        'rulesets',pg_total_relation_size('public.dream_event_rulesets'),
        'instances',pg_total_relation_size('public.dream_event_instances')),
    'queue',(SELECT jsonb_object_agg(level,metrics) FROM results WHERE summary=1),
    'page',$3::bigint,'page_size',$1::bigint,
    'total',(SELECT count(*) FROM results WHERE summary=0),
    'items',coalesce((SELECT jsonb_agg(item) FROM (
        SELECT level,rule_key,action,event_type,source,metrics
        FROM results WHERE summary=0
        ORDER BY priority,rule_key,event_type,source,action LIMIT $1 OFFSET $2
    ) item),'[]'::jsonb))
