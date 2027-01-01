pub(in crate::app::process) fn discover_select_start_jobs(pending: impl std::fmt::Display, scope: impl std::fmt::Display) -> String {
    format!("WITH jobs AS (
             SELECT j.id,j.available_at,r.launcher_agent_id,({pending}) AS ready,
                    greatest(j.available_at,
                        j.locked_at + make_interval(secs=>greatest(30.0,2*$1::float8))) AS due
             FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id
             WHERE {scope} AND j.status='pending'
         )
         SELECT ARRAY(
             SELECT id FROM (
                 SELECT id,available_at,row_number() OVER (
                     PARTITION BY launcher_agent_id ORDER BY available_at,id) AS position
                 FROM jobs WHERE ready
             ) eligible ORDER BY position,available_at,id LIMIT 4
         ),min(due) FROM jobs")
}

pub(in crate::app::process) fn resolve_select_runs(scope: impl std::fmt::Display, native_wait: impl std::fmt::Display, wait: impl std::fmt::Display) -> String {
    format!("SELECT id FROM public.process_runs r WHERE r.id=$1 AND (({scope}) OR ({native_wait})) AND {wait}
         FOR UPDATE SKIP LOCKED")
}

pub(in crate::app::process) fn discover_select_statement_timestamp(scope: impl std::fmt::Display, native_wait: impl std::fmt::Display, wait: impl std::fmt::Display) -> String {
    format!("WITH active AS (
             SELECT r.id,r.xmin::text AS version,coalesce(r.updated_at,r.created_at) AS changed,
                greatest(
                    $1::float8 - extract(epoch FROM statement_timestamp()-coalesce(r.updated_at,r.created_at))::float8,
                    CASE WHEN pg_input_is_valid(r.engine_metadata->>'next_refresh_at','timestamp with time zone')
                         THEN extract(epoch FROM (r.engine_metadata->>'next_refresh_at')::timestamptz-statement_timestamp())::float8
                         ELSE 0 END
                ) AS delay
             FROM public.process_runs r
             WHERE {scope} AND r.status IN ('running','waiting','unknown','cancelling')
               AND nullif(r.engine_run_id,'') IS NOT NULL
               AND NOT (r.status='waiting' AND coalesce(r.engine_metadata#>>'{{input_preparation,status}}','')
                        IN ('collecting','ready'))
         ), due AS (
             SELECT id,version,changed FROM active WHERE delay<=0 ORDER BY changed,id LIMIT 4
         )
         SELECT ARRAY(SELECT id FROM public.process_runs r WHERE (({scope}) OR ({native_wait})) AND {wait}
                      ORDER BY finished_at,id LIMIT 100) AS waits,
                coalesce((SELECT jsonb_agg(jsonb_build_array(id,version) ORDER BY changed,id) FROM due),'[]') AS polls,
                (SELECT min(delay) FROM active WHERE delay>0) AS delay")
}

pub(in crate::app::process) fn poll_select_runs(wait: impl std::fmt::Display) -> String {
    format!("SELECT status,({wait}) FROM public.process_runs r WHERE id=$1")
}
