use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn search_select_definitions() -> String {
    format!("{PRINCIPALS}
         SELECT d.code, d.label FROM public.process_definitions d
         {SHARE_CONFIG}
         WHERE d.deleted_at IS NULL AND d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL
           AND d.label ILIKE $1 ESCAPE '/' AND {NATIVE_ACL}
         ORDER BY d.label, d.id")
}

pub(in crate::app::process) fn read_select_definitions() -> String {
    format!("{PRINCIPALS}, permitted AS (
                    SELECT d.id,({NATIVE_ACL} OR ($4 IS NOT NULL AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6)))) AS allowed
                    FROM public.process_definitions d {SHARE_CONFIG}
                    CROSS JOIN LATERAL (SELECT d.agent_id AS launcher_agent_id) r

                    WHERE d.code=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
                 )
                 SELECT CASE WHEN p.allowed THEN jsonb_build_object('id',d.code,'title',d.label,
                       'description',d.description,'revision',d.revision) END,
                       CASE WHEN p.allowed THEN d.bpmn_xml END
                 FROM permitted p JOIN public.process_definitions d ON d.id=p.id")
}

pub(in crate::app::process) const READ_SELECT_RUNS: &str = "SELECT jsonb_build_object('id',r.id,'title',coalesce(nullif(r.launch_snapshot->>'process_label',''),d.label),
                    'description',NULL,'revision',r.launch_snapshot#>'{definition,revision}',
                    'graph',CASE WHEN NOT $2 THEN r.launch_snapshot#>'{definition,graph}' END),
                    d.code,CASE WHEN $2 THEN d.bpmn_xml END
                 FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
                 WHERE r.id=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND d.code IS NOT NULL";
