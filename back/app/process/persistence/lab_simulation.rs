use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn load_select_definitions() -> String {
    format!("{PRINCIPALS}
             SELECT d.code, d.archived, d.revision,
                    CASE WHEN {NATIVE_ACL} THEN d.bpmn_xml END AS xml
             FROM public.process_definitions d {SHARE_CONFIG}
             WHERE d.code=ANY($1) AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
               AND EXISTS (SELECT FROM public.users u WHERE u.id=$2 AND u.is_active)")
}
