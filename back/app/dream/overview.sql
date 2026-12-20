WITH observation AS MATERIALIZED (
    SELECT runtime,pending,pending_at,pending_requested FROM public.dream_monitoring
    WHERE id=1 AND published_at >= clock_timestamp() - interval '15 seconds'
), mechanisms AS (
    SELECT fact->>'mechanism_key' AS mechanism_key, (fact->>'pending')::bigint AS pending, position
    FROM observation CROSS JOIN LATERAL jsonb_array_elements(pending) WITH ORDINALITY AS facts(fact,position)
), activity AS (
    SELECT m.mechanism_key,m.pending,m.position,
        count(*) FILTER (WHERE r.status='running') AS running,
        count(*) FILTER (WHERE r.status='retry') AS retry,
        count(*) FILTER (WHERE r.status='success') AS success,
        count(*) FILTER (WHERE r.status='error') AS error,
        coalesce(sum(r.result_count),0) AS result_count,
        coalesce(sum(r.cost),0) AS cost
    FROM mechanisms m LEFT JOIN public.dream_receipts r USING (mechanism_key)
    GROUP BY m.position,m.mechanism_key,m.pending
), totals AS (
    SELECT coalesce(jsonb_agg(to_jsonb(a)-'position' ORDER BY position),'[]'::jsonb) AS mechanisms,
           coalesce(sum(pending+running+retry),0) AS pending_operations,
           coalesce(sum(success+error),0) AS completed_operations,
           coalesce(sum(pending+running+retry) FILTER (WHERE mechanism_key='memory.extract_work'),0) AS unscanned_work_items,
           coalesce(sum(running),0) AS running_receipts,coalesce(sum(retry),0) AS retry_receipts,
           coalesce(sum(success),0) AS successful_receipts,coalesce(sum(error),0) AS error_receipts,
           coalesce(sum(cost),0) AS total_cost
    FROM activity a
), applied AS (
    SELECT count(*) FILTER (WHERE operation->>'action'='CREATE') AS memories_created,
           count(*) FILTER (WHERE operation->>'action'='LINK') AS memories_linked
    FROM public.dream_receipts r CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(r.prepared_payload#>'{application,operations}')='array'
             THEN r.prepared_payload#>'{application,operations}' ELSE '[]'::jsonb END
    ) operation
    WHERE r.status='success' AND r.mechanism_key IN (
        'memory.extract_work','memory.extract_conversation_round','memory.extract_voice_turn')
)
-- A stale reader only needs the request flag. Defer the receipt scans until
-- the authorized snapshot contains fresh mechanism counters.
SELECT CASE WHEN o.pending IS NOT NULL AND
            o.pending_at >= clock_timestamp() - make_interval(secs=>$1::integer)
        THEN (
            SELECT to_jsonb(totals)||to_jsonb(applied)||jsonb_build_object(
                'runtime',o.runtime,'total_operations',pending_operations+completed_operations,
                'terminal_work_items',(SELECT count(*) FROM public.work
                    WHERE status IN ('SUCCESS','ERROR') AND deleted_at IS NULL))
            FROM totals CROSS JOIN applied
        ) END AS payload, o.pending_requested
FROM observation o
