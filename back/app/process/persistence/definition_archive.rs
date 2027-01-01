use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn check_select_definitions() -> String {
    format!("{PRINCIPALS}
        SELECT d.code,d.label,d.bpmn_xml FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.id<>$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived
          AND strpos(d.bpmn_xml,$6)>0 AND strpos(d.bpmn_xml,'callActivity')>0 AND {NATIVE_ACL}
        ORDER BY d.label,d.id")
}
