pub(in crate::app::process) const ACCEPT_SELECT_RUN_EVENTS: &str = "SELECT payload FROM public.process_run_events WHERE run_id=$1 AND event_id=$2";

pub(in crate::app::process) const PERSIST_UPDATE_RUNS: &str = "UPDATE public.process_runs
            SET engine_metadata=jsonb_set(engine_metadata #- '{native,wait_refresh_at}' #- '{native,decision_poll_after}','{next_refresh_at}','null'::jsonb)
            WHERE id=$1";

pub(in crate::app::process) const PERSIST_INSERT_RUN_EVENTS: &str = "INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
         VALUES($1,$2,'native','run.signal.received',$3) RETURNING id::bigint";

pub(in crate::app::process) const PERSIST_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=$2 WHERE id=$1";

pub(in crate::app::process) const MISMATCH: &str = "SELECT n.id,n.context,EXISTS(SELECT 1 FROM public.process_signal_deliveries d
          WHERE d.target_occurrence_id=n.id AND d.target_scope_key IS NULL
          AND d.settled_at IS NULL AND d.emitted_at<$2)
         FROM public.process_node_runs n WHERE n.run_id=$1 AND n.status='waiting'
         AND n.context->>'pending_waits' IS NOT NULL FOR UPDATE OF n";
