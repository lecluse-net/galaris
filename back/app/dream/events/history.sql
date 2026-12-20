WITH {active}, open AS (
    SELECT d.priority,d.status,d.available_at,{eligible} AS enabled
    FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
    WHERE d.status IN ('pending','retry','running','error')
), volume AS MATERIALIZED (
    SELECT priority, count(*) AS total,
        count(*) FILTER (WHERE attempts > 1) AS retried,
        count(*) FILTER (WHERE status='success'
            AND updated_at >= statement_timestamp() - interval '5 minutes') AS completed_5m
    FROM dream_event_deliveries GROUP BY priority
), stats AS (
    SELECT level,
        coalesce(max(v.total),0) AS total,
        coalesce(max(v.retried),0) AS retried,
        coalesce(max(v.completed_5m),0) AS completed_5m,
        count(*) FILTER (WHERE waiting AND enabled AND due) AS ready,
        count(*) FILTER (WHERE waiting AND enabled AND NOT due) AS scheduled,
        count(*) FILTER (WHERE waiting AND NOT enabled) AS suspended,
        count(*) FILTER (WHERE status='running') AS running,
        count(*) FILTER (WHERE status='error') AS errors,
        floor(extract(epoch FROM statement_timestamp() -
            min(available_at) FILTER (WHERE waiting AND enabled AND due))) AS oldest_ready_seconds
    FROM (VALUES (1,'high'),(2,'normal'),(3,'low')) levels(priority,level)
    LEFT JOIN volume v USING(priority)
    LEFT JOIN (SELECT *,status IN ('pending','retry') AS waiting,
               available_at<=statement_timestamp() AS due FROM open) jobs USING(priority)
    GROUP BY level
)
SELECT jsonb_build_object(
'queue',(SELECT jsonb_object_agg(level,to_jsonb(stats)-'level') FROM stats),
'page',$3::bigint,'page_size',$1::bigint,
'total',(SELECT coalesce(sum(total),0) FROM volume),
'items',coalesce((SELECT jsonb_agg(row) FROM (
    SELECT {fields},
        d.status IN ('pending','retry') AND NOT {eligible} AS suspended
    FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
    ORDER BY d.created_at DESC,d.id DESC LIMIT $1 OFFSET $2
) row),'[]'::jsonb))
