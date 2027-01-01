pub(in crate::app::process) const ELIGIBLE_SELECT_DEFINITIONS: &str = "SELECT d.id,d.label FROM public.process_definitions d

         WHERE d.service_id=$3 AND d.agent_id=$1 AND d.engine_process_id=$2 AND d.code IS NULL
           AND NOT d.archived AND d.deleted_at IS NULL FOR SHARE OF d";

pub(in crate::app::process) const LAUNCH_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

pub(in crate::app::process) const BY_KEY_SELECT_WORK_ID: &str = "SELECT id,requester_user_id,work_id,caller_node_attempt_id,status,engine_run_id,true AS deduplicated,
                (await_work_id IS NOT NULL OR await_resolved_at IS NOT NULL) AS attached,
                launch_snapshot->>'external_dispatch_work_id' IS NOT DISTINCT FROM work_id::text AS bound
         FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2
          AND (idempotency_key=$3 OR (idempotency_key=$4
              AND launch_snapshot->>'external_dispatch_retry_source' IS NULL
              AND launch_snapshot->>'goal_cycle' IS NULL
              AND launch_snapshot->>'calendar_trigger' IS NULL
              AND launch_snapshot->>'mcp_request' IS NULL
              AND requester_user_id IS NOT NULL))
          AND engine_code='n8n' AND deleted_at IS NULL
         ORDER BY (idempotency_key=$3) DESC LIMIT 1 FOR UPDATE";

pub(in crate::app::process) const FIND_DUPLICATE_RUN: &str = "SELECT id,requester_user_id,work_id,caller_node_attempt_id,status,engine_run_id,true AS deduplicated,
                (await_work_id IS NOT NULL OR await_resolved_at IS NOT NULL) AS attached,
                launch_snapshot->>'external_dispatch_work_id' IS NOT DISTINCT FROM work_id::text AS bound
         FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND content_fingerprint=$3
           AND engine_code='n8n' AND deleted_at IS NULL
           AND created_at>=clock_timestamp()-$4::integer*interval '1 second'
         ORDER BY created_at DESC,id DESC LIMIT 1 FOR UPDATE";

pub(in crate::app::process) const ADMIT_INSERT_RUNS: &str = "INSERT INTO public.process_runs(
            id,process_id,launcher_agent_id,requester_user_id,work_id,
            parent_run_id,root_run_id,caller_node_attempt_id,launch_snapshot,
            engine_code,correlation_id,callback_token,input,idempotency_key,content_fingerprint)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'n8n',$10,$11,$12,$13,$14)
         ON CONFLICT(launcher_agent_id,process_id,idempotency_key)
            WHERE idempotency_key IS NOT NULL DO NOTHING";

pub(in crate::app::process) const VALIDATE_ORIGIN_SELECT_NODE_ATTEMPTS: &str = "SELECT r.id,coalesce(r.root_run_id,r.id),a.id,
            (r.launcher_agent_id<>$2 OR r.engine_code<>'galaris' OR r.deleted_at IS NOT NULL
             OR r.status NOT IN ('running','waiting')
             OR r.engine_metadata#>>'{native,cancel_requested}' IS NOT DISTINCT FROM 'true'
             OR n.status NOT IN ('running','waiting','ready') OR n.finished_at IS NOT NULL
             OR a.finished_at IS NOT NULL OR a.status NOT IN ('started','accepted')
             OR EXISTS(SELECT FROM public.process_node_attempts newer
                       WHERE newer.node_run_id=n.id AND newer.number>a.number))
         FROM public.process_node_attempts a
         JOIN public.process_node_runs n ON n.id=a.node_run_id
         JOIN public.process_runs r ON r.id=n.run_id
         WHERE a.work_id=$1 ORDER BY a.created_at DESC LIMIT 1 FOR UPDATE OF r FOR SHARE OF n,a";

pub(in crate::app::process) const VALIDATE_ORIGIN_SELECT_RUNS: &str = "WITH RECURSIVE ancestry(parent) AS (
           SELECT parent_run_id FROM public.process_runs WHERE id=$1
           UNION ALL SELECT r.parent_run_id FROM public.process_runs r
           JOIN ancestry a ON a.parent=r.id
         ) CYCLE parent SET cyclic USING path
         SELECT EXISTS(SELECT FROM ancestry WHERE cyclic)";

pub(in crate::app::process) const ACTOR_SELECT_RUNS: &str = "SELECT requester_user_id,(launch_snapshot->>'external_dispatch_role_id')::integer,
                launch_snapshot->>'external_dispatch_retry_source' IS NOT NULL,
                process_id,launch_snapshot->>'workflow_id' FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id IS NOT NULL AND deleted_at IS NULL
           AND engine_code='n8n' AND launch_snapshot->>'external_dispatch_runtime'='rust'
           AND launch_snapshot ? 'external_dispatch_role_id' FOR SHARE";

pub(in crate::app::process) const RESTART_SELECT_RUNS: &str = "SELECT r.id,r.process_id,r.launcher_agent_id,d.engine_process_id,r.status,
                r.input,r.work_id,r.parent_run_id,r.root_run_id,r.caller_node_attempt_id,r.launch_snapshot
         FROM public.process_runs r JOIN public.agents a ON a.id=r.launcher_agent_id
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='n8n'
           AND a.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR UPDATE OF r FOR SHARE OF a,d";

pub(in crate::app::process) const ENSURE_SELECT_RUNS: &str = "SELECT work_id,await_work_id,engine_code='n8n' FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND deleted_at IS NULL
           AND (engine_code='n8n' OR (engine_code='galaris' AND launch_snapshot->>'mcp_dispatch_runtime'='rust'))
         FOR UPDATE";

pub(in crate::app::process) const ENSURE_UPDATE_RUNS: &str = "UPDATE public.process_runs
             SET await_work_id=$2,await_resolved_at=NULL,updated_at=clock_timestamp() WHERE id=$1";
