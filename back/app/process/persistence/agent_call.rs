pub(in crate::app::process) const RECORD_SELECT_RUNS: &str = "SELECT r.id
            FROM public.process_runs r
            JOIN public.process_definitions d ON d.id=r.process_id AND d.deleted_at IS NULL
            JOIN public.agents target ON target.id=d.agent_id AND target.deleted_at IS NULL
            JOIN public.agents launcher ON launcher.id=r.launcher_agent_id AND launcher.deleted_at IS NULL
            WHERE $8::jsonb ? d.service_id::text AND r.deleted_at IS NULL AND (launcher.user_id=$1 OR $2)
              AND target.id=$3 AND target.code=$4 AND (
                r.id=$5 OR ($5 IS NULL AND d.engine_process_id=$6 AND r.engine_run_id=$7
                    AND $8->d.service_id::text->>'code'=r.engine_code AND (target.user_id=$1 OR $2)))
            ORDER BY r.id LIMIT 2 FOR UPDATE OF r FOR SHARE OF d,launcher,target";

pub(in crate::app::process) const RECORD_INSERT_RUN_EVENTS: &str = "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
            VALUES($1,'agent','agent.called',$2)";

pub(in crate::app::process) const MANAGED_DEFINITION_SELECT_DEFINITIONS: &str = "SELECT d.id,d.label FROM public.process_definitions d
        JOIN public.agents target ON target.id=d.agent_id AND target.deleted_at IS NULL
        WHERE d.deleted_at IS NULL AND (target.user_id=$1 OR $2)
          AND target.id=$3 AND d.engine_process_id=$4 AND d.service_id=$5 FOR SHARE OF d,target";

pub(in crate::app::process) const LOOKUP_SELECT_RUNS: &str = "SELECT EXISTS(SELECT FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
          WHERE d.engine_process_id=$1 AND d.agent_id=$2 AND r.engine_run_id=$3)";

pub(in crate::app::process) const ATTACH_INSERT_RUNS: &str = "INSERT INTO public.process_runs
            (id,process_id,launcher_agent_id,launch_snapshot,engine_code,engine_run_id,correlation_id,callback_token,status)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
            ON CONFLICT (engine_code,engine_run_id) WHERE engine_run_id IS NOT NULL DO NOTHING";
