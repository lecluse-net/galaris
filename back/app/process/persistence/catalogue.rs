use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn catalogue_sql(sort: impl std::fmt::Display, direction: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS}, candidates AS (
             SELECT d.id,d.code,d.label,d.description,d.archived,
                    CASE WHEN d.code IS NOT NULL THEN 'Galaris' ELSE $11::jsonb->d.service_id::text->>'label' END AS tool,
                    nullif(concat_ws(' ',a.first_name,a.last_name),'') AS agent
             FROM public.process_definitions d
             {SHARE_CONFIG}

             LEFT JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
             WHERE $11::jsonb ? d.service_id::text AND d.deleted_at IS NULL AND ($6::bool IS NULL OR (d.code IS NOT NULL)=$6)
               AND ($7::bool IS NULL OR d.archived=$7)
               AND ((d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND {NATIVE_ACL})
                 OR (d.code IS NULL AND ($3 OR d.agent_id IS NULL OR d.agent_id IN (SELECT id FROM principals))
                     AND ($8::int IS NULL OR d.agent_id=$8)))
         ), filtered AS (
             SELECT * FROM candidates WHERE $1::text=''
                OR strpos(lower(label),lower($1))>0 OR strpos(lower(description),lower($1))>0
                OR strpos(lower(tool),lower($1))>0 OR strpos(lower(agent),lower($1))>0
         ), bounds AS (
             SELECT count(*) AS total,
                    least($10::bigint,greatest(1,(count(*)-1)/$9::bigint+1)) AS page
             FROM filtered
         ), selected AS (
             SELECT * FROM filtered ORDER BY {sort} {direction} NULLS LAST,id
             LIMIT $9 OFFSET (SELECT (page-1)*$9 FROM bounds)
         ), runs AS (
             SELECT r.process_id,r.id,r.status,r.created_at,
                    r.status NOT IN ('success','error','cancelled') AS active
             FROM public.process_runs r JOIN selected d ON d.id=r.process_id
             WHERE r.deleted_at IS NULL AND
                ($3 OR r.engine_code='galaris' OR r.launcher_agent_id IN (SELECT id FROM principals))
         ), counts AS (
             SELECT r.process_id, count(*) FILTER (WHERE r.active) AS active_runs,
                    count(*) FILTER (WHERE r.active AND EXISTS (
                        SELECT FROM public.process_node_runs n
                        WHERE n.run_id=r.id AND n.status='waiting' AND
                         (n.context#>>'{{activity_question,status}}'='pending' OR
                          (SELECT a.status FROM public.process_node_attempts a
                           WHERE a.node_run_id=n.id ORDER BY a.number DESC LIMIT 1)='human_waiting')
                    )) AS human_waiting_runs
             FROM runs r GROUP BY r.process_id
         ), latest AS (
             SELECT DISTINCT ON (process_id) process_id,
                    jsonb_build_object('id',id,'status',status,'created_at',created_at) AS latest_run
             FROM runs ORDER BY process_id,created_at DESC,id DESC
         ), summaries AS (
             SELECT d.*,coalesce(c.active_runs,0) AS active_runs,
                    coalesce(c.human_waiting_runs,0) AS human_waiting_runs,l.latest_run
             FROM selected d LEFT JOIN counts c ON c.process_id=d.id
             LEFT JOIN latest l ON l.process_id=d.id
         )
         SELECT total,page,coalesce((SELECT jsonb_agg(summaries ORDER BY {sort} {direction} NULLS LAST,id)
                                      FROM summaries),'[]'::jsonb) FROM bounds")
}
