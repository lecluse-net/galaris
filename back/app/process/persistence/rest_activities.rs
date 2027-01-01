pub(in crate::app::process) fn page_select(scope: impl std::fmt::Display) -> String {
    format!("SELECT a.created_at,a.id,coalesce($6::timestamptz,statement_timestamp()) AS through {scope}
         AND ($1::timestamptz IS NULL OR ((a.created_at,a.id)>($1,$2) AND a.created_at<=$6))
         AND ($4::uuid IS NULL OR r.id=$4) AND NOT a.id=ANY($5::uuid[])
         ORDER BY a.created_at,a.id LIMIT $3")
}

pub(in crate::app::process) fn lock_select(scope: impl std::fmt::Display) -> String {
    format!("SELECT a.id AS attempt,r.id AS run,n.id AS node,n.node_key,a.status,coalesce(a.receipt,'null'::jsonb) AS receipt,
          r.launch_snapshot AS snapshot,n.context,r.data,r.execution_state AS state,
          coalesce(a.input,'{{}}'::jsonb) AS input,
          r.launcher_agent_id AS agent,r.requester_user_id AS requester,
          (r.status='cancelling' OR n.status='cancelling' OR r.engine_metadata#>>'{{native,status}}'='cancelling'
            OR r.engine_metadata#>>'{{native,cancel_requested}}'='true') IS TRUE AS stopping
          {scope} AND a.id=$1 FOR UPDATE OF r,n,a SKIP LOCKED")
}

pub(in crate::app::process) const HANDLE_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET context=context||'{\"rest_uncertain\":true}'::jsonb WHERE id=$1";

pub(in crate::app::process) const PREPARE_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts SET status='failed',
                receipt=CASE WHEN $2 THEN '{\"status\":\"rejected\"}'::jsonb ELSE receipt END,
                error=$3 WHERE id=$1";

pub(in crate::app::process) const PREPARE_UPDATE_NODE_ATTEMPTS_2: &str = "UPDATE public.process_node_attempts SET status='started',
       receipt=receipt||jsonb_build_object('worker_token',$2::text,'lease_until',clock_timestamp()+interval '360 seconds')
       WHERE id=$1 AND status='rest_ready' AND error IS NULL AND finished_at IS NULL";

pub(in crate::app::process) const EXECUTE_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts a
                         SET receipt=jsonb_set(a.receipt,'{lease_until}',to_jsonb(clock_timestamp()+interval '360 seconds'))
                         FROM public.process_node_runs n, public.process_runs r
                         WHERE n.id=a.node_run_id AND n.run_id=r.id AND r.id=$3 AND r.deleted_at IS NULL
                         AND r.status IN ('running','cancelling') AND r.finished_at IS NULL
                         AND a.id=$1 AND a.status='started' AND a.receipt->>'worker_token'=$2";

pub(in crate::app::process) const EXECUTE_SELECT_RUNS: &str = "SELECT id FROM public.process_runs WHERE id=$1
            AND status IN ('running','cancelling') AND deleted_at IS NULL AND finished_at IS NULL FOR UPDATE";

pub(in crate::app::process) const EXECUTE_UPDATE_NODE_ATTEMPTS_2: &str = "UPDATE public.process_node_attempts a SET
            status=CASE WHEN $3::jsonb IS NULL THEN 'started' ELSE 'returned' END,
            receipt=coalesce($3,jsonb_set(a.receipt,'{lease_until}',to_jsonb(clock_timestamp()))),
            error=CASE WHEN $3::jsonb IS NULL THEN 'REST outcome is unknown. Reconcile before retrying.' END
            FROM public.process_node_runs n WHERE a.node_run_id=n.id AND n.run_id=$4
              AND a.id=$1 AND a.status='started' AND a.receipt->>'worker_token'=$2
              AND n.status IN ('waiting','cancelling')";

pub(in crate::app::process) const LAUNCH_UPDATE_NODE_RUNS: &str = "UPDATE public.process_node_runs SET status='waiting',
        started_at=coalesce(started_at,clock_timestamp()),context=$2 WHERE id=$1";

pub(in crate::app::process) const LAUNCH_UPDATE_RUNS: &str = "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
        updated_at=clock_timestamp() WHERE id=$1";

pub(in crate::app::process) const LAUNCH_INSERT_NODE_ATTEMPTS: &str = "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,input,receipt)
        VALUES($1,$2,1,'rest_ready',$3,$4)";

pub(in crate::app::process) const RESULT: &str = "SELECT status,coalesce(receipt,'null'::jsonb)
        FROM public.process_node_attempts WHERE id=$1 AND node_run_id=$2 FOR UPDATE";

pub(in crate::app::process) const COMPLETE_UPDATE_NODE_ATTEMPTS: &str = "UPDATE public.process_node_attempts SET status='completed',receipt=$2,
        finished_at=clock_timestamp() WHERE node_run_id=$1 AND status='returned'";
