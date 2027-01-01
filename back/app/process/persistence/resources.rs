use crate::app::process::run_access::{PRINCIPALS, SHARE_CONFIG, LOCKED_NATIVE_ACL};

pub(in crate::app::process) fn definition_scope_scope_definitions() -> String {
    format!("FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND (NOT d.archived OR $6)
            AND NOT starts_with(d.engine_process_id,'agent_admin:')
            AND ((d.code IS NULL AND d.agent_id=$4) OR
                (d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND ({LOCKED_NATIVE_ACL}
                 OR (($6 OR $1::text IS NULL) AND ($7::int[] IS NULL OR d.agent_id=ANY($7))))))")
}

pub(in crate::app::process) fn authorize_definitions_select(scope: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}
        SELECT CASE WHEN $9 THEN d.code ELSE d.engine_process_id END AS key
        {scope} AND $10::jsonb ? d.service_id::text AND (CASE WHEN $9 THEN d.code ELSE d.engine_process_id END)=ANY($8)
        ORDER BY d.id FOR SHARE OF d")
}

pub(in crate::app::process) fn definitions_select(scope: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}
        SELECT CASE WHEN $1::text IS NOT NULL AND d.code IS NOT NULL THEN d.bpmn_xml END AS xml,
            jsonb_build_object('workflow_id',d.engine_process_id,'definition_id',d.id,'native_code',d.code,
                'label',d.label,'description',d.description,'service_id',d.service_id,
                'service_code',CASE WHEN $11::jsonb->d.service_id::text->>'code' IN ('galaris','fake','n8n')
                    THEN $11::jsonb->d.service_id::text->>'code' ELSE '' END,
                'created_at',d.created_at,'updated_at',d.updated_at)
            || CASE WHEN d.code IS NOT NULL AND $1 IS NOT NULL THEN
                jsonb_build_object('id',d.id,'code',d.code,'title',d.label,'revision',d.revision,'archived',d.archived)
               ELSE '{{}}'::jsonb END AS metadata
        {scope}
            AND $11::jsonb ? d.service_id::text AND ($1 IS NULL OR CASE WHEN $6 THEN d.code ELSE d.engine_process_id END=$1)
            AND ($8::text='' OR strpos(lower(d.engine_process_id),lower($8))>0
                OR strpos(lower(d.label),lower($8))>0 OR strpos(lower(d.description),lower($8))>0)
        ORDER BY d.label,d.engine_process_id,d.id OFFSET $9 LIMIT $10 FOR SHARE OF d")
}

pub(in crate::app::process) fn reply_names_select_runs() -> String {
    format!("{PRINCIPALS}
         SELECT {LOCKED_NATIVE_ACL} FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
         WHERE r.id=$1 AND r.requester_user_id=$2 AND r.deleted_at IS NULL
           AND r.launcher_agent_id=$6 AND r.engine_code='galaris' AND r.status='success'
           AND d.deleted_at IS NULL AND d.code IS NOT NULL FOR SHARE OF r,d")
}

pub(in crate::app::process) const FETCH_SELECT_RUNS: &str = "SELECT CASE WHEN NOT $4 THEN input_provenance->$3::text END,
                CASE WHEN NOT $4 THEN (input->$3::text)::text END
         FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND engine_code='galaris' AND deleted_at IS NULL
           AND (SELECT node->'inputs' FROM jsonb_array_elements(
               CASE WHEN jsonb_typeof(launch_snapshot#>'{definition,graph,nodes}')='array'
               THEN launch_snapshot#>'{definition,graph,nodes}' ELSE '[]'::jsonb END
             ) AS nodes(node) WHERE node->>'kind'='start' LIMIT 1) @> jsonb_build_array($3::text)
         FOR SHARE";

pub(in crate::app::process) fn run_scope_scope_runs() -> String {
    format!("FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         {SHARE_CONFIG}
         WHERE r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND NOT starts_with(d.engine_process_id,'agent_admin:')
           AND ($6::int[] IS NULL OR r.launcher_agent_id=ANY($6)
             OR CASE WHEN r.engine_code='galaris' THEN d.code IS NOT NULL AND {LOCKED_NATIVE_ACL}
                     ELSE r.launcher_agent_id=$4 END)")
}

pub(in crate::app::process) fn authorize_observation_select(scope: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}
        SELECT r.id {scope} AND r.id=ANY($1) AND (NOT $7 OR r.engine_code='galaris')
        ORDER BY r.id FOR SHARE OF r,d")
}

pub(in crate::app::process) fn visible_select(scope: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}
         SELECT r.engine_code,jsonb_build_object(
            'id',r.id,'label',d.label,'status',r.status,'created_at',r.created_at,
            'workflow_id',d.engine_process_id,'resource_uri','galaris://processes/runs/'||r.id
         ) AS summary
         {scope} AND ($1::uuid IS NULL OR r.id=$1)
           AND ($7='' OR strpos(lower(d.label),lower($7))>0
              OR strpos(lower(d.engine_process_id),lower($7))>0
              OR strpos(lower(r.status),lower($7))>0 OR strpos(r.id::text,lower($7))>0)
         ORDER BY r.created_at DESC,r.id OFFSET $8 LIMIT $9 FOR SHARE OF r,d")
}

pub(in crate::app::process) const DATA_SELECT_RUNS: &str = "SELECT data,data_revision FROM public.process_runs WHERE id=$1";

pub(in crate::app::process) const FETCH_SELECT_FINISHED_AT: &str = "SELECT jsonb_build_object('process_id',process_id,'engine_code',engine_code,
          'service_code',engine_code,'started_at',started_at,'finished_at',finished_at,
          'updated_at',updated_at,'error_code',error_code,
          'duration_seconds',CASE WHEN finished_at IS NOT NULL THEN
            greatest(0,extract(epoch FROM finished_at-created_at)) END)
         || CASE WHEN engine_code='galaris' THEN jsonb_build_object(
            'paused',engine_metadata#>'{native,paused}' IS NOT DISTINCT FROM 'true'::jsonb,
            'data_revision',data_revision,
            'definition_revision',CASE WHEN jsonb_typeof(launch_snapshot#>'{definition,revision}')='number'
                THEN launch_snapshot#>'{definition,revision}' END,
            'data_uri','galaris://processes/runs/'||id||'/data',
            'attachments_uri','galaris://processes/runs/'||id||'/attachments/')
         ELSE '{}'::jsonb END
         FROM public.process_runs WHERE id=$1";

pub(in crate::app::process) const FETCH_SELECT_NODE_RUNS: &str = "SELECT count(*) FROM public.process_node_runs WHERE run_id=$1";

pub(in crate::app::process) const FETCH_SELECT_NODE_RUNS_2: &str = "SELECT jsonb_build_object('id',id,'node_key',node_key,'status',status,
            'started_at',started_at,'finished_at',finished_at,
            'iteration',CASE WHEN jsonb_typeof(coalesce(context#>'{loop,index}',context->'foreach_index'))='number'
                THEN coalesce(context#>'{loop,index}',context->'foreach_index') END)
         FROM public.process_node_runs WHERE run_id=$1
         ORDER BY admission_order,id OFFSET $2 LIMIT $3 FOR SHARE";

pub(in crate::app::process) const FETCH_SELECT_RUN_EVENTS: &str = "SELECT jsonb_build_object('id',id,'type',event_type,'created_at',created_at)
         FROM public.process_run_events
         WHERE run_id=$1 AND id>$2::bigint AND event_type<>'run.inputs.provenance'
         ORDER BY id LIMIT $3 FOR SHARE";
