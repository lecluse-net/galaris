pub(in crate::app::process) fn list_select_definitions(fields: &str) -> String {
    format!("SELECT {fields} FROM public.process_definitions d
             WHERE d.deleted_at IS NULL AND d.code IS NULL AND ($1::int IS NULL OR d.agent_id=$1)
               AND ($2 OR d.agent_id IS NULL OR d.agent_id IN
                    (SELECT id FROM public.agents WHERE user_id=$3 AND deleted_at IS NULL))
             ORDER BY d.label")
}

pub(in crate::app::process) fn detail(fields: &str) -> String {
    format!("SELECT {fields},
             (d.agent_id IS NULL OR $3 OR d.agent_id IN
                (SELECT id FROM public.agents WHERE user_id=$2 AND deleted_at IS NULL)) AS in_scope
         FROM public.process_definitions d
         WHERE d.id=$1 AND d.deleted_at IS NULL AND d.code IS NULL")
}
