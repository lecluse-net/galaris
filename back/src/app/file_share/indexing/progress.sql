-- Keep the page and its counters on one snapshot. Never fetch the crawler's
-- private frontier, connection credentials or pending repair payloads.
SELECT jsonb_build_object(
    'runs', coalesce((
        SELECT jsonb_agg(page ORDER BY page.updated_at DESC, page.id)
        FROM (
            SELECT id, agent_id, root_uri, status, scanned, directories,
                   max_entries, max_depth, attempts, error_type,
                   started_at, updated_at, next_attempt_at
            FROM public.file_index_runs
            WHERE agent_id=$1
            ORDER BY updated_at DESC, id
            LIMIT $2 OFFSET $3
        ) page
    ), '[]'::jsonb),
    'total', (SELECT count(*) FROM public.file_index_runs WHERE agent_id=$1),
    'pending_repairs', count(*) FILTER (WHERE status='pending'),
    'failed_repairs', count(*) FILTER (WHERE status='error')
)
FROM public.file_observation_repairs
WHERE agent_id=$1
