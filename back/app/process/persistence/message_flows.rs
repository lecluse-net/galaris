pub(in crate::app::process) const SERVE_SELECT_MESSAGE_DISPATCHES: &str = "SELECT min(available_at) FROM public.process_message_dispatches
                    WHERE delivered_at IS NULL";

pub(in crate::app::process) const ATTEMPT_SELECT_MESSAGE_DISPATCHES: &str = "SELECT id,route,correlation,payload,source_occurrence_id FROM public.process_message_dispatches
         WHERE delivered_at IS NULL AND available_at<=statement_timestamp() AND ($1::uuid IS NULL OR id=$1)
         ORDER BY available_at,id LIMIT 1 FOR UPDATE SKIP LOCKED";

pub(in crate::app::process) const ATTEMPT_UPDATE_MESSAGE_DISPATCHES: &str = "UPDATE public.process_message_dispatches SET delivered_at=clock_timestamp(),
            target_occurrence_id=$2,target_run_id=$3 WHERE id=$1";

pub(in crate::app::process) const ATTEMPT_UPDATE_MESSAGE_DISPATCHES_2: &str = "UPDATE public.process_message_dispatches SET attempts=least(attempts,6)+1,
            available_at=clock_timestamp()+least(120,1 << (least(attempts,6)+1))*interval '1 second'
            WHERE id=$1";

pub(in crate::app::process) const DELIVER_SELECT_NODE_RUNS: &str = "SELECT r.id,r.process_id,r.launcher_agent_id,r.requester_user_id,d.owner_user_id,d.agent_id
         FROM public.process_node_runs n JOIN public.process_runs r ON r.id=n.run_id
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE n.id=$1 AND r.engine_code='galaris' AND r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND (d.owner_user_id IS NOT NULL OR d.agent_id IS NOT NULL) FOR SHARE OF d,r";

pub(in crate::app::process) const DELIVER_SELECT_RUNS: &str = "SELECT r.id FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id<>$1 AND r.engine_code='galaris' AND r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND r.launcher_agent_id=$2 AND r.requester_user_id IS NOT DISTINCT FROM $3
           AND d.owner_user_id IS NOT DISTINCT FROM $4 AND d.agent_id IS NOT DISTINCT FROM $5
           AND r.status IN ('waiting','running') AND (EXISTS(
             SELECT FROM public.process_node_runs n WHERE n.run_id=r.id AND n.status='waiting'
               AND n.context->'pending_waits' @> $6 AND n.context->>'wake_receipt' IS NULL)
             OR ($7 AND r.engine_metadata#>'{native,scope_messages}' @> $8))
         ORDER BY r.id FOR SHARE OF d FOR UPDATE OF r";

pub(in crate::app::process) const DELIVER_SELECT_RUNS_2: &str = "SELECT launch_snapshot#>>'{definition,xml}',launch_snapshot->'bpmn_participant'
             FROM public.process_runs WHERE id=$1 AND launch_snapshot#>>'{definition,xml}' IS NOT NULL
              AND status IN ('waiting','running') AND deleted_at IS NULL";

pub(in crate::app::process) const START_SELECT_DEFINITIONS: &str = "SELECT id FROM public.process_definitions WHERE id<>$1 AND owner_user_id IS NOT DISTINCT FROM $2
          AND agent_id IS NOT DISTINCT FROM $3 AND deleted_at IS NULL AND NOT archived AND code IS NOT NULL
          AND strpos(bpmn_xml,$4)>0 AND strpos(bpmn_xml,$5)>0 ORDER BY id FOR SHARE";

pub(in crate::app::process) const START_SELECT_DEFINITIONS_2: &str = "SELECT bpmn_xml FROM public.process_definitions WHERE id=$1";
