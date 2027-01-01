use crate::app::process::run_access::{PRINCIPALS, SHARE_CONFIG, LOCKED_NATIVE_ACL};

pub(in crate::app::process) fn target_select_definitions() -> String {
    format!("{PRINCIPALS} SELECT d.bpmn_xml FROM public.process_definitions d {SHARE_CONFIG}
                    WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived
                    AND ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {LOCKED_NATIVE_ACL}) FOR SHARE OF d")
}
