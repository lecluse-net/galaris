use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) const RESOURCES_SELECT_NODE_RUNS: &str = "jsonb_build_object('id',r.id,'label',coalesce(nullif(r.launch_snapshot->>'process_label',''),d.label),
                 'process_id',r.process_id,'engine_code',r.engine_code,'status',r.status,'created_at',r.created_at,
                 'workflow_id',d.engine_process_id,'started_at',r.started_at,'finished_at',r.finished_at,'updated_at',r.updated_at)
                 || CASE WHEN $1::uuid IS NOT NULL AND r.engine_code='galaris' THEN
                    jsonb_build_object('data',r.data,'data_revision',r.data_revision,
                    'data_uri','galaris://processes/runs/'||r.id||'/data',
                    'output',r.output,'error',r.error_message,'error_code',r.error_code,
                    'definition_revision',r.launch_snapshot#>'{definition,revision}',
                    'paused',coalesce(r.engine_metadata#>'{native,paused}','false'::jsonb),
                    'page',1,'page_size',greatest(1,(SELECT count(*) FROM public.process_node_runs n WHERE n.run_id=r.id)),
                    'total',(SELECT count(*) FROM public.process_node_runs n WHERE n.run_id=r.id),
                    'nodes',coalesce((SELECT jsonb_agg(n ORDER BY n.admission_order,n.id) FROM
                        (SELECT id,node_key,occurrence,admission_order,status,started_at,finished_at
                         FROM public.process_node_runs WHERE run_id=r.id ORDER BY admission_order,id) n),'[]'::jsonb),
                    'events',coalesce((SELECT jsonb_agg(e ORDER BY e.id) FROM
                        (SELECT id,event_type AS type,payload FROM public.process_run_events
                         WHERE run_id=r.id AND event_type<>'run.inputs.provenance' ORDER BY id) e),'[]'::jsonb))
                 ELSE '{}'::jsonb END";

pub(in crate::app::process) fn resources_select_definitions() -> String {
    format!("{PRINCIPALS}
                SELECT jsonb_build_object('workflow_id',d.engine_process_id,'definition_id',d.id,
                  'native_code',d.code,'label',d.label,'description',d.description,'service_id',d.service_id,
                  'service_code',$11::jsonb->d.service_id::text->>'code','revision',d.revision,'created_at',d.created_at,'updated_at',d.updated_at)
                FROM public.process_definitions d  {SHARE_CONFIG}
                WHERE $11::jsonb ? d.service_id::text AND d.deleted_at IS NULL AND NOT d.archived AND NOT starts_with(d.engine_process_id,'agent_admin:')
                 AND ((d.code IS NULL AND d.agent_id=$6) OR (d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND {NATIVE_ACL}))
                 AND ($1::text IS NULL OR CASE WHEN $7 THEN d.code ELSE d.engine_process_id END=$1)
                 AND strpos(lower(concat_ws(' ',d.label,d.code,d.description,d.engine_process_id)),lower($8))>0
                ORDER BY d.label,d.engine_process_id,d.id OFFSET $9 LIMIT $10")
}
