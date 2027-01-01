pub(in crate::app::process) const DEFINITION_SELECT_DEFINITIONS: &str = "SELECT d.id,d.agent_id,d.label FROM public.process_definitions d

         JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
         WHERE d.service_id=$4 AND d.engine_process_id=$1 AND d.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR SHARE OF d,a";

pub(in crate::app::process) const EXISTING_SELECT_RUNS: &str = "SELECT id,process_id,deleted_at IS NOT NULL FROM public.process_runs
             WHERE engine_code='n8n' AND engine_run_id=$1 FOR UPDATE";

pub(in crate::app::process) const INSERT_INSERT_RUNS: &str = "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,launch_snapshot,
             engine_code,engine_run_id,correlation_id,callback_token,status,output,raw_snapshot,
             error_code,error_message)
             VALUES(gen_random_uuid(),$1,$2,$3,'n8n',$4,$5,$6,$7,$8,$9,$10,$11)
             ON CONFLICT DO NOTHING";
