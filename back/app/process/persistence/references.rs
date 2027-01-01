use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn reference_titles_select_definitions() -> String {
    format!("{PRINCIPALS}
         SELECT 'galaris://processes/' || d.code,d.label
         FROM public.process_definitions d
         {SHARE_CONFIG}
         CROSS JOIN LATERAL (SELECT d.agent_id AS launcher_agent_id) r

         WHERE d.code=ANY($1::text[]) AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
           AND (($7::integer[] IS NULL OR r.launcher_agent_id=ANY($7)) OR {NATIVE_ACL})
         UNION ALL
         SELECT 'galaris://processes/runs/' || r.id,COALESCE(NULLIF(r.launch_snapshot->>'process_label',''),d.label)
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         {SHARE_CONFIG}

         WHERE r.id=ANY($6::uuid[]) AND r.deleted_at IS NULL AND r.engine_code='galaris'
           AND d.deleted_at IS NULL AND d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL
           AND (r.launch_snapshot#>'{{definition,graph}}') IS DISTINCT FROM 'null'::jsonb
           AND r.launch_snapshot#>'{{definition,graph}}' IS NOT NULL
           AND (($7::integer[] IS NULL OR r.launcher_agent_id=ANY($7)) OR {NATIVE_ACL})")
}
