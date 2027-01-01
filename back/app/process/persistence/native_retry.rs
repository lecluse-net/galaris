pub(in crate::app::process) const LOCK_SELECT_NODE_RUNS: &str = "SELECT r.process_id,r.launcher_agent_id,r.status,r.input,r.launch_snapshot,d.code,
              (r.error_code IS NOT DISTINCT FROM 'effect_outcome_unknown'
               OR r.error_code IS NOT DISTINCT FROM 'remote_python_stop_unconfirmed'
               OR r.engine_metadata#>'{native,python,uncertain}' IS NOT DISTINCT FROM 'true'::jsonb OR EXISTS (
                  SELECT FROM process_node_runs n JOIN process_node_attempts a ON a.node_run_id=n.id
                  WHERE n.run_id=r.id AND (n.status='unknown' OR a.status='started'))) AS uncertain
             FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
             WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris'
               AND d.deleted_at IS NULL AND d.code IS NOT NULL FOR SHARE OF r,d";

pub(in crate::app::process) const CHECKPOINT_SELECT_NODE_RUNS: &str = "SELECT id FROM process_node_runs WHERE run_id=$1 FOR SHARE";

pub(in crate::app::process) const CHECKPOINT_SELECT_NODE_RUNS_2: &str = "SELECT a.id FROM process_node_runs n JOIN process_node_attempts a ON a.node_run_id=n.id
                     WHERE n.run_id=$1 FOR SHARE OF a";

pub(in crate::app::process) const CHECKPOINT_SELECT_NODE_RUNS_3: &str = "SELECT context->'values' FROM process_node_runs
            WHERE run_id=$1 AND node_key=$2 AND status='error'";
