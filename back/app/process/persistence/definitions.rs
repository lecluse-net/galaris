use crate::app::process::run_access::{PRINCIPALS, NATIVE_ACL, NATIVE_WRITE_ACL, SHARE_CONFIG};

pub(in crate::app::process) fn definition_read_sql_select_definitions() -> String {
    format!("{PRINCIPALS} SELECT d.id,d.label,d.code,d.bpmn_xml,{NATIVE_WRITE_ACL} AS can_write FROM public.process_definitions d {SHARE_CONFIG}
         WHERE d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL}")
}

pub(in crate::app::process) fn active_round_runs_sql_select(human: impl std::fmt::Display, agent: impl std::fmt::Display) -> String {
    format!("SELECT h.* FROM ({human}) h WHERE h.engine_code <> 'galaris'
             OR h.id IN (SELECT a.id FROM ({agent}) a)")
}
