WITH active AS (
    SELECT id,agent_id,root_uri,status,scanned,directories,max_entries,max_depth,
           attempts,error_type,started_at,updated_at,next_attempt_at
    FROM public.file_index_runs
    WHERE agent_id=$1 AND connection_id=$2 AND binding_stamp=$3 AND runtime='internal'
      AND root_uri=$4 AND status IN ('queued','running','retry')
    ORDER BY started_at,id LIMIT 1
), created AS (
    INSERT INTO public.file_index_runs
        (id,agent_id,connection_id,binding_stamp,runtime,root_uri,status,frontier,
         scanned,directories,max_entries,max_depth,attempts,started_at,updated_at,next_attempt_at)
    SELECT gen_random_uuid(),$1,$2,$3,'internal',$4,'queued',
           jsonb_build_array(jsonb_build_object('uri',$4::text,'cursor',NULL,'depth',0)),
           0,0,$5,$6,0,statement_timestamp(),statement_timestamp(),statement_timestamp()
    WHERE NOT EXISTS (SELECT FROM active)
    RETURNING id,agent_id,root_uri,status,scanned,directories,max_entries,max_depth,
              attempts,error_type,started_at,updated_at,next_attempt_at
), queued AS MATERIALIZED (
    -- A replay returns the active row without waking the scheduler.
    SELECT to_jsonb(created) AS run, pg_catalog.pg_notify($7,$8) FROM created
)
SELECT to_jsonb(active) FROM active
UNION ALL SELECT run FROM queued
