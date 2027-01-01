use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn children_select_runs() -> String {
    format!("{PRINCIPALS}, visible AS (
            SELECT r.id,r.created_at
            FROM public.process_runs r
            LEFT JOIN public.process_definitions d ON d.id=r.process_id
            {SHARE_CONFIG}

            WHERE r.parent_run_id=$1 AND r.deleted_at IS NULL
              AND ((d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL})
                   OR ($4 IS NOT NULL AND ($8::integer[] IS NULL OR r.launcher_agent_id=ANY($8))))
         ), selected AS (
            SELECT id FROM visible ORDER BY created_at,id LIMIT $6 OFFSET $7
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(jsonb_build_object(
                    'id',r.id,'status',r.status,'engine_code',r.engine_code,
                    'process_label',coalesce(r.launch_snapshot->'process_label','\"\"'::jsonb)
                ) ORDER BY r.created_at,r.id),'[]'::jsonb)
         FROM selected JOIN public.process_runs r ON r.id=selected.id")
}
