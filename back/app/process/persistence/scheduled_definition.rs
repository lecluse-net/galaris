pub(in crate::app::process) const OPTIONS_SELECT_DEFINITIONS: &str = "SELECT d.id,d.label,d.code FROM public.process_definitions d
         WHERE d.deleted_at IS NULL AND NOT d.archived AND ($2::integer IS NULL OR d.id=$2)
           AND NOT starts_with(d.engine_process_id,'agent_admin:')
           AND NOT starts_with(d.engine_process_id,'service_admin:')
           AND ((d.code IS NULL AND d.agent_id=$1) OR (
               d.code IS NOT NULL AND EXISTS(
                   SELECT FROM public.share_effective_access e
                   WHERE e.share_id=d.share_id AND e.agent_id=$1
               )
           ))
         ORDER BY d.label,d.id";
