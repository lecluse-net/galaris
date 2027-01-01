pub(in crate::app::process) const LOCKED_SELECT_START_JOBS: &str = "SELECT id,process_id,launcher_agent_id,status,data_revision,launch_snapshot,engine_metadata,input,data,input_provenance,
           EXISTS(SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id) OR EXISTS(SELECT FROM public.process_node_runs n WHERE n.run_id=r.id) AS admitted
         FROM public.process_runs r WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris' FOR UPDATE OF r";

pub(in crate::app::process) const VERIFY_RESOURCES_SELECT_RUNS: &str = "SELECT coalesce(requester_user_id,(launch_snapshot->>'import_owner')::integer,
           (launch_snapshot->>'native_work_requester')::integer, (launch_snapshot->>'native_participant')::integer),
          (launch_snapshot->>'http_role_id')::integer FROM public.process_runs
          WHERE id=$1 AND deleted_at IS NULL AND (requester_user_id IS NOT NULL OR launch_snapshot ?| ARRAY['import_owner','native_work_requester','native_participant']) FOR SHARE";

pub(in crate::app::process) const ATTACH_INSERT_RUN_FILES: &str = "INSERT INTO public.process_run_files(id,run_id,file_id,uri,name,position,created_by)
             SELECT gen_random_uuid(),$1,$2,$3,$4,coalesce(max(position),-1)+1,$5
             FROM public.process_run_files WHERE run_id=$1 AND deleted_at IS NULL";
