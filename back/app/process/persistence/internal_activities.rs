pub(in crate::app::process) const OCCURRENCES_SELECT_NODE_RUNS: &str = "WITH matching AS (
             SELECT id, admission_order FROM public.process_node_runs
             WHERE run_id=$1 AND node_key=$2 AND coalesce(context->'body_path','[]'::jsonb)=$3
         ), selected AS (
             SELECT id FROM matching ORDER BY admission_order DESC,id DESC LIMIT $4 OFFSET $5
         )
         SELECT (SELECT count(*) FROM matching),
                coalesce(jsonb_agg(jsonb_build_object(
                    'id',n.id,'node_key',n.node_key,'status',n.status,
                    -- Match the node detail's UTC isoformat, including all six
                    -- fractional digits whenever the timestamp has a fraction.
                    'started_at',regexp_replace(to_char(n.started_at AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS.US'),'[.]000000$','') || '+00:00',
                    'finished_at',regexp_replace(to_char(n.finished_at AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS.US'),'[.]000000$','') || '+00:00',
                    'output',n.output,
                    'body_path',coalesce(n.context->'body_path','[]'::jsonb),
                    'iteration',coalesce(n.context#>'{loop,index}',n.context->'foreach_index')
                ) ORDER BY n.admission_order DESC,n.id DESC),'[]'::jsonb)
         FROM selected JOIN public.process_node_runs n ON n.id=selected.id";
