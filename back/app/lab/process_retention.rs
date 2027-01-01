pub(crate) fn subscribe() {
    crate::app::process::capabilities::LAB_RUNS.subscribe(|(db, runs)| Box::pin(async move {
        sqlx::query_scalar("SELECT DISTINCT run_id FROM public.lab_process_cases WHERE run_id=ANY($1)")
            .bind(runs).fetch_all(db).await
    })).expect("unique Lab run retention responder");
}
