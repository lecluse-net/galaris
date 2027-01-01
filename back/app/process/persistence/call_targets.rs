use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn read() -> String {
    format!("{PRINCIPALS}
        SELECT d.code,d.label,CASE WHEN NOT d.archived THEN d.bpmn_xml END
        FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND d.code IS NOT NULL
          AND (NOT d.archived OR d.code=$1) AND {NATIVE_ACL}
        ORDER BY d.label,d.id")
}
