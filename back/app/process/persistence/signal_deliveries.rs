pub(in crate::app::process) const DELIVER_SELECT_SIGNAL_DELIVERIES: &str = "SELECT d.* FROM public.process_signal_deliveries d
          WHERE d.settled_at IS NULL AND d.target_scope_key IS NULL
            AND ($1::uuid IS NULL OR d.target_occurrence_id=$1)
            AND NOT EXISTS (SELECT FROM public.process_signal_deliveries older
                WHERE older.target_occurrence_id=d.target_occurrence_id AND older.settled_at IS NULL
                  AND (older.emitted_at,older.emission_index,older.id)<(d.emitted_at,d.emission_index,d.id))
          ORDER BY d.emitted_at,d.emission_index,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED";

pub(in crate::app::process) const DELIVER_SELECT_RUNS: &str = "SELECT FROM public.process_runs r JOIN public.process_node_runs n ON n.run_id=r.id
        WHERE n.id=$1 FOR UPDATE OF r";

pub(in crate::app::process) const DELIVER_SELECT_SIGNAL_DELIVERIES_2: &str = "SELECT id FROM public.process_signal_deliveries
        WHERE target_occurrence_id=$1 AND settled_at IS NULL
        ORDER BY emitted_at,emission_index,id LIMIT 1";

pub(in crate::app::process) const DELIVER_UPDATE_SIGNAL_DELIVERIES: &str = "UPDATE public.process_signal_deliveries SET accepted=$2,settled_at=clock_timestamp()
        WHERE id=$1 AND settled_at IS NULL";

pub(in crate::app::process) const APPLY_SELECT_NODE_RUNS: &str = "SELECT target.id,source.process_id,target.process_id
             FROM public.process_node_runs receiver
             JOIN public.process_runs target ON target.id=receiver.run_id
             JOIN public.process_node_runs emitter ON emitter.id=$1
             JOIN public.process_runs source ON source.id=emitter.run_id
             WHERE receiver.id=$2 AND source.engine_code='galaris' AND target.engine_code='galaris'
               AND source.launcher_agent_id=target.launcher_agent_id
               AND source.requester_user_id IS NOT DISTINCT FROM target.requester_user_id
               AND source.deleted_at IS NULL AND target.deleted_at IS NULL";

pub(in crate::app::process) const APPLY_SELECT_DEFINITIONS: &str = "SELECT owner_user_id,agent_id FROM public.process_definitions
             WHERE id IN ($1,$2) AND deleted_at IS NULL ORDER BY id FOR SHARE";

pub(in crate::app::process) const MATCHES_SELECT_SIGNAL_DELIVERIES: &str = "SELECT n.id,n.context,EXISTS(SELECT FROM public.process_signal_deliveries d
            WHERE d.target_occurrence_id=n.id AND d.target_scope_key IS NULL
              AND d.settled_at IS NULL AND d.emitted_at<$2)
          FROM public.process_node_runs n WHERE n.run_id=$1 AND n.status='waiting'
            AND n.context->>'pending_waits' IS NOT NULL AND ($3::uuid IS NULL OR n.id=$3)";

pub(in crate::app::process) fn matches_update(query: impl std::fmt::Display) -> String {
    format!("{query} FOR UPDATE OF n")
}

pub(in crate::app::process) const ACTIVE_SELECT_RUNS: &str = "SELECT status,engine_metadata->'native' FROM public.process_runs
        WHERE id=$1 AND engine_code='galaris' AND deleted_at IS NULL";

pub(in crate::app::process) fn active_update(query: impl std::fmt::Display) -> String {
    format!("{query} FOR UPDATE")
}

pub(in crate::app::process) const ACCEPT_SELECT_RUN_EVENTS: &str = "SELECT payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2";

pub(in crate::app::process) const EMIT_INSERT_SIGNAL_DELIVERIES: &str = "INSERT INTO public.process_signal_deliveries
        (id,source_occurrence_id,target_occurrence_id,target_node_key,reference,emitted_at)
        SELECT gen_random_uuid(),$1,n.id,n.node_key,$2,statement_timestamp()
        FROM public.process_node_runs sender
        JOIN public.process_runs source ON source.id=sender.run_id
        JOIN public.process_runs target ON target.launcher_agent_id=source.launcher_agent_id
          AND target.requester_user_id=source.requester_user_id
          AND target.status='running' AND target.engine_code='galaris' AND target.deleted_at IS NULL
        JOIN public.process_node_runs n ON n.run_id=target.id AND n.status='waiting'
        WHERE sender.id=$1 AND n.context#>'{pending_waits,0,signal_ref}'=$2
          AND NOT n.context ? 'wake_receipt'
        ON CONFLICT DO NOTHING";
