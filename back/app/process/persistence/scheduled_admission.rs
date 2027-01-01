pub(in crate::app::process) const ADMIT_CALENDAR_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

pub(in crate::app::process) const ADMIT_CALENDAR_SELECT_RUNS: &str = "SELECT id FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 AND deleted_at IS NULL";

pub(in crate::app::process) const RECORD_SELECT_DEFINITION_REVISIONS: &str = "SELECT bpmn_sources FROM public.process_definition_revisions
             WHERE process_id=$1 AND revision=$2";

pub(in crate::app::process) const RECORD_INSERT_RUNS: &str = "INSERT INTO public.process_runs (id,process_id,launcher_agent_id,engine_code,correlation_id,
               callback_token,launch_snapshot,input,idempotency_key,engine_metadata,input_provenance,work_id,
               requester_user_id,content_fingerprint)
         VALUES ($1,$2,$3,'galaris',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)";

pub(in crate::app::process) const SCHEDULED_TARGET_SELECT_DEFINITIONS: &str = "SELECT id FROM public.process_definitions
         WHERE code=$1 AND deleted_at IS NULL AND NOT archived ORDER BY id LIMIT 2 FOR SHARE";

pub(in crate::app::process) const VISIBLE_DEFINITION_SELECT_DEFINITIONS: &str = "SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,$3::jsonb->d.service_id::text->>'code' AS engine
         FROM public.process_definitions d
         WHERE $3::jsonb ? d.service_id::text AND d.id=$1 AND d.deleted_at IS NULL AND NOT d.archived
           AND EXISTS (SELECT FROM public.agents a WHERE a.id=$2 AND a.deleted_at IS NULL)
         FOR SHARE OF d";

pub(in crate::app::process) const QUEUE_START_INSERT_START_JOBS: &str = "WITH job AS (
             INSERT INTO public.process_start_jobs(run_id) VALUES($1) RETURNING run_id
         )
         INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
         SELECT job.run_id,e.key,e.source,e.kind,e.payload FROM job CROSS JOIN (VALUES
             (1,CASE WHEN $2 THEN 'run:created' END,'galaris','run.created',$3::jsonb),
             (2,CASE WHEN $2 THEN 'engine:start:requested' END,'galaris','engine.start.requested',$4::jsonb),
             (3,'run:inputs:origins','native','run.inputs.provenance',$5::jsonb)
         ) e(ordinal,key,source,kind,payload) WHERE e.payload IS NOT NULL ORDER BY e.ordinal";

pub(in crate::app::process) const EVENT_INSERT_RUN_EVENTS: &str = "INSERT INTO public.process_run_events (run_id,event_id,source,event_type,payload)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT (run_id,event_id) DO NOTHING";

pub(in crate::app::process) const ADMIT_GOAL_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

pub(in crate::app::process) const ADMIT_GOAL_SELECT_RUNS: &str = "SELECT id,coalesce(deleted_at IS NULL AND engine_code=$4
           AND launch_snapshot->'goal_cycle'='true'::jsonb AND (CASE WHEN launch_snapshot ? 'goal_requester'
          THEN (launch_snapshot->>'goal_requester')::integer ELSE requester_user_id END) IS NOT DISTINCT FROM $5,false)
         FROM public.process_runs WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3";

pub(in crate::app::process) const ADMIT_GOAL_UPDATE_RUNS: &str = "UPDATE public.process_runs SET requester_user_id=$2 WHERE id=$1";

pub(in crate::app::process) const EXTERNAL_INSERT_RUNS: &str = "INSERT INTO public.process_runs (id,process_id,launcher_agent_id,requester_user_id,
         engine_code,correlation_id,callback_token,launch_snapshot,input,idempotency_key)
         VALUES ($1,$2,$3,$4,'n8n',$5,$6,$7,'{}',$8)";

pub(in crate::app::process) const EXTERNAL_INSERT_START_JOBS: &str = "INSERT INTO public.process_start_jobs (run_id) VALUES ($1)";
