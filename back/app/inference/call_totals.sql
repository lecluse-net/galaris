-- Archived traces still contribute to physical costs, never to visible counters.
SELECT count(*) FILTER (WHERE deleted_at IS NULL AND status <> 'running' AND (NOT $6 OR failed)) AS total,
    count(*) FILTER (WHERE deleted_at IS NULL AND status = 'running') AS running,
    count(*) FILTER (WHERE deleted_at IS NULL AND status = 'completed') AS completed,
    count(*) FILTER (WHERE deleted_at IS NULL AND failed) AS errors,
    coalesce(sum(cost),0) AS total_cost, coalesce(sum(inference_cost),0) AS total_inference_cost
FROM period
