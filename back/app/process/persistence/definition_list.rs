use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn list_select_definitions() -> String {
    format!("{PRINCIPALS}, visible AS (
             SELECT d.id, d.code, d.label AS title, d.archived
             FROM public.process_definitions d
             {SHARE_CONFIG}
             WHERE d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
               AND d.code IS NOT NULL AND {NATIVE_ACL}
         ), entries AS (
             SELECT * FROM visible ORDER BY title, id LIMIT $1 OFFSET $6
         )
         SELECT (SELECT count(*) FROM visible),
                COALESCE(jsonb_agg(entries ORDER BY title, id), '[]'::jsonb)
         FROM entries")
}
