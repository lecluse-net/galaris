use crate::app::process::run_access::{PRINCIPALS, SHARE_CONFIG};

pub(in crate::app::process) const CHECK_PARTICIPANT_SELECT_DEFINITION_REVISIONS: &str = "SELECT bpmn_sources FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2";

pub(in crate::app::process) const FIND_DUPLICATE_RUN: &str = "SELECT id,status,engine_run_id,true AS deduplicated,launch_snapshot->>'start_event_id' AS start_event_id,
         coalesce(deleted_at IS NULL AND engine_code='galaris' AND requester_user_id=$3
           AND launch_snapshot->>'http_dispatch_runtime'='rust'
           AND (launch_snapshot->'http_actor_assignments') IS NOT DISTINCT FROM $9::jsonb
           AND (launch_snapshot->'bpmn_participant') IS NOT DISTINCT FROM $10::jsonb
           AND (launch_snapshot->>'http_retry_source') IS NOT DISTINCT FROM $7::text
           AND (launch_snapshot#>>'{retry_checkpoint,revision}') IS NOT DISTINCT FROM $8::text,false) AS owned
         FROM public.process_runs WHERE launcher_agent_id=$1 AND process_id=$2
           AND (idempotency_key=$4 OR (content_fingerprint=$5 AND deleted_at IS NULL AND requester_user_id=$3
                 AND NOT starts_with(coalesce(idempotency_key,''),'lab-process-case:')
                 AND (launch_snapshot->>'http_retry_source') IS NOT DISTINCT FROM $7::text
                 AND (launch_snapshot#>>'{retry_checkpoint,revision}') IS NOT DISTINCT FROM $8::text
                 AND created_at>=clock_timestamp()-$6::integer*interval '1 second'))
         ORDER BY created_at DESC,id DESC LIMIT 1";

pub(in crate::app::process) const ADMIT_IN_SELECT: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

pub(in crate::app::process) const ADMIT_IN_SELECT_RUNS: &str = "SELECT launch_snapshot FROM public.process_runs
            WHERE id=$1 AND process_id=$2 AND launcher_agent_id=$3 AND deleted_at IS NULL FOR SHARE";

pub(in crate::app::process) const AUTHORIZE_LAUNCH_SELECT_DEFINITIONS: &str = "SELECT archived FROM public.process_definitions
         WHERE code=$1 AND deleted_at IS NULL AND bpmn_xml IS NOT NULL FOR SHARE";

pub(in crate::app::process) const AUTHORIZE_LAUNCH_SELECT_DEFINITIONS_2: &str = "SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,'galaris'::text AS engine
         FROM public.process_definitions d
         WHERE d.id=$1 AND d.service_id=$2";

pub(in crate::app::process) const STILL_ALLOWED_SELECT_RUNS: &str = "SELECT d.id,r.launcher_agent_id,r.requester_user_id
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id

         WHERE d.service_id=$2 AND r.id=$1 AND r.requester_user_id IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived
           AND d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL
           AND d.engine_process_id=r.launch_snapshot->>'workflow_id' FOR SHARE OF d";

pub(in crate::app::process) fn still_allowed_select_definitions(acl: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS} SELECT coalesce({acl},false)
         FROM public.process_definitions d {SHARE_CONFIG} WHERE d.id=$1")
}
