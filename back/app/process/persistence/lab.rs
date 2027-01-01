pub(in crate::app::process) const TERMINAL_RUN_IDS: &str = "SELECT id FROM public.process_runs WHERE status IN ('success','error','cancelled')";

pub(in crate::app::process) const LOCK_DEFINITION_SELECT_DEFINITIONS: &str = "SELECT d.id FROM public.process_definitions d
         JOIN public.share_configs c ON c.id=d.share_id
         WHERE d.code=$1 AND d.deleted_at IS NULL FOR SHARE OF d,c";

pub(in crate::app::process) fn lab_source_select_definitions(definitions: impl std::fmt::Display) -> String {
    format!("SELECT d.id,d.revision,v.bpmn_xml,coalesce(v.can_write,false)
         FROM public.process_definitions d LEFT JOIN ({definitions}) v ON v.id=d.id
         WHERE d.code=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL")
}

pub(in crate::app::process) fn agent_can_read_native_select(definitions: impl std::fmt::Display) -> String {
    format!("SELECT EXISTS(SELECT FROM ({definitions}) v WHERE v.id=$1 AND v.bpmn_xml IS NOT NULL)")
}

pub(in crate::app::process) fn lock_visible_revision_select_definitions(definitions: impl std::fmt::Display) -> String {
    format!("SELECT EXISTS(SELECT FROM public.process_definitions d JOIN ({definitions}) v ON v.id=d.id
         WHERE d.id=$1 AND d.revision=$6 AND v.bpmn_xml IS NOT NULL FOR SHARE OF d)")
}

pub(in crate::app::process) const LOCK_NATIVE_SOURCE_SELECT_DEFINITIONS: &str = "SELECT id,revision,bpmn_xml FROM public.process_definitions
         WHERE code=$1 AND deleted_at IS NULL AND bpmn_xml IS NOT NULL AND NOT archived FOR SHARE";

pub(in crate::app::process) static EVIDENCE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    crate::app::process::run_access::visible_run_projection(
        "CASE WHEN r.status IN ('success','error','cancelled') THEN jsonb_build_object(
            'id',r.id,'status',r.status,'output',r.output,'error',r.error_message,
            'definition_revision',r.launch_snapshot#>'{definition,revision}',
            'data',r.data,'data_uri','galaris://processes/runs/'||r.id::text||'/data',
            'duration_seconds',extract(epoch FROM r.finished_at-r.started_at))
         ELSE jsonb_build_object('id',r.id,'status',r.status) END",
        "",
        "r.id=$1 AND r.engine_code='galaris' AND r.launcher_agent_id=$6",
    )
});
