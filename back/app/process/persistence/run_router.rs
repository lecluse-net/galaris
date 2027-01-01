use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) const LAUNCHER: &str = "LEFT JOIN public.agents launcher ON launcher.id = r.launcher_agent_id AND launcher.deleted_at IS NULL";

pub(in crate::app::process) const HISTORIES_SELECT_RUN_EVENTS: &str = "SELECT id,run_id,event_id,source,event_type,payload,created_at
         FROM public.process_run_events
         WHERE run_id=ANY($1) AND (run_id=ANY($2) OR event_type <> 'run.inputs.provenance')
         ORDER BY run_id,created_at,id";

pub(in crate::app::process) fn analyze_visible_update(sql: impl std::fmt::Display) -> String {
    format!("{sql} FOR NO KEY UPDATE OF r")
}

pub(in crate::app::process) fn analyze_visible_update_runs(visible: impl std::fmt::Display) -> String {
    format!("UPDATE public.process_runs SET analysis=$6,updated_at=clock_timestamp()
         WHERE id=$1 AND id IN ({visible})")
}

pub(in crate::app::process) fn query_select_runs(run_fields: impl std::fmt::Display, launcher: impl std::fmt::Display) -> String {
    format!("{PRINCIPALS} SELECT {run_fields} FROM public.process_runs r
          LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG} {launcher}
          WHERE r.deleted_at IS NULL AND ($1::uuid IS NULL OR r.id=$1)
           AND ($6::int[] IS NULL OR r.launcher_agent_id=ANY($6))
           AND ($7::int IS NULL OR r.launcher_agent_id=$7)
           AND ($8::text IS NULL OR d.engine_process_id=$8)
           AND ($9::text IS NULL OR r.status=$9)
           AND ($1 IS NOT NULL OR d.deleted_at IS NULL)
           AND (NOT $10::boolean OR r.engine_code<>'galaris' OR (d.deleted_at IS NULL AND {NATIVE_ACL}))
           ORDER BY r.created_at DESC,r.id DESC LIMIT $11 FOR SHARE OF r")
}

pub(in crate::app::process) const READ_SELECT_PRINCIPALS: &str = "d.deleted_at IS NULL AND ($3 OR r.launcher_agent_id IN (SELECT id FROM principals))
         AND ($1::integer IS NULL OR r.launcher_agent_id = $1)
         AND ($6::integer IS NULL OR r.process_id = $6)
         AND ($7::text IS NULL OR d.engine_process_id = $7)
         AND ($8::text IS NULL OR r.status = $8)
         AND ($9::boolean IS NULL OR (r.status NOT IN ('success','error','cancelled')) = $9)
         AND ($10::timestamptz IS NULL OR r.created_at >= $10)
         AND ($11::timestamptz IS NULL OR r.created_at <= $11)
         AND ($12::text IS NULL OR r.id::text ILIKE $12 OR r.status ILIKE $12
              OR r.engine_run_id ILIKE $12 OR d.engine_process_id ILIKE $12 OR d.label ILIKE $12)";

pub(in crate::app::process) fn read_select_visible(visible: impl std::fmt::Display, sort: impl std::fmt::Display, direction: impl std::fmt::Display, run_fields: impl std::fmt::Display, launcher: impl std::fmt::Display) -> String {
    format!("WITH visible AS ({visible}), selected AS (
             SELECT id FROM visible ORDER BY {sort} {direction}, id {direction} OFFSET $13 LIMIT $14
         ), summaries AS (
             SELECT {run_fields} FROM selected s JOIN public.process_runs r ON r.id=s.id
             JOIN public.process_definitions d ON d.id=r.process_id {launcher}
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(to_jsonb(row_data) ORDER BY {sort} {direction}, id {direction}), '[]'::jsonb)
         FROM summaries row_data")
}

pub(in crate::app::process) fn room_runs_select_visible(runs: impl std::fmt::Display, run_fields: impl std::fmt::Display, launcher: impl std::fmt::Display) -> String {
    format!("WITH visible AS ({runs}), selected AS (
            SELECT id FROM visible ORDER BY created_at DESC,id DESC OFFSET $7 LIMIT $8
         ), summaries AS (
            SELECT {run_fields} FROM selected s JOIN public.process_runs r ON r.id=s.id
            LEFT JOIN public.process_definitions d ON d.id=r.process_id {launcher}
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.created_at DESC,s.id DESC),'[]'::jsonb)
         FROM summaries s")
}
