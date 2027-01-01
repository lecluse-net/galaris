use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) const BATCH_SELECT_SIGNAL_START_DELIVERIES: &str = "SELECT id,source_occurrence_id,target_process_id,target_node_key,reference,payload,emitted_at,emission_index
             FROM public.process_signal_start_deliveries WHERE settled_at IS NULL
             AND ($1::timestamptz IS NULL OR (emitted_at,emission_index,id)>($1,$2,$3))
             ORDER BY emitted_at,emission_index,id LIMIT 1 FOR UPDATE SKIP LOCKED";

pub(in crate::app::process) const BATCH_UPDATE_SIGNAL_START_DELIVERIES: &str = "UPDATE public.process_signal_start_deliveries SET settled_at=clock_timestamp(),target_run_id=$2 WHERE id=$1";

pub(in crate::app::process) const START_SELECT_NODE_RUNS: &str = "SELECT r.process_id,r.launcher_agent_id,r.requester_user_id FROM public.process_node_runs n
         JOIN public.process_runs r ON r.id=n.run_id WHERE n.id=$1 AND r.deleted_at IS NULL
         AND r.engine_code='galaris' FOR SHARE OF r";

pub(in crate::app::process) const START_SELECT_DEFINITIONS: &str = "SELECT id,owner_user_id,agent_id FROM public.process_definitions
         WHERE id IN ($1,$2) AND deleted_at IS NULL ORDER BY id FOR SHARE";

pub(in crate::app::process) const DEFINITION_SELECT_DEFINITIONS: &str = "SELECT code IS NOT NULL FROM public.process_definitions WHERE id=$1";

pub(in crate::app::process) fn definition_select_definitions() -> String {
    format!("{PRINCIPALS} SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,$6::jsonb->d.service_id::text->>'code' AS engine
         FROM public.process_definitions d  {SHARE_CONFIG}
         WHERE $6::jsonb ? d.service_id::text AND d.id=$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived AND {NATIVE_ACL} FOR SHARE OF d")
}

pub(in crate::app::process) const STILL_ALLOWED_SELECT_RUNS: &str = "SELECT launcher_agent_id,requester_user_id,process_id,launch_snapshot->>'workflow_id' FROM public.process_runs WHERE id=$1";

pub(in crate::app::process) const ADMIT_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

pub(in crate::app::process) const ADMIT_SELECT_RUNS: &str = "SELECT id,launch_snapshot,requester_user_id,deleted_at IS NOT NULL FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 FOR SHARE";

pub(in crate::app::process) const ADMIT_SELECT_DEFINITION_REVISIONS: &str = "SELECT bpmn_sources FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2";

pub(in crate::app::process) const ADMIT_UPDATE_RUNS: &str = "UPDATE public.process_runs SET requester_user_id=$2 WHERE id=$1";
