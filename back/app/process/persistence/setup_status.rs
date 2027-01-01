pub(in crate::app::process) const HAS_CONFIGURED_PROCESSES_SELECT_DEFINITIONS: &str = "SELECT EXISTS(
            SELECT FROM public.process_definitions process
            WHERE process.deleted_at IS NULL
              AND ($1::integer IS NULL OR process.agent_id IS NULL OR EXISTS(
                SELECT FROM public.agents agent WHERE agent.id = process.agent_id
                  AND agent.user_id = $1 AND agent.deleted_at IS NULL
              ))
        )";
