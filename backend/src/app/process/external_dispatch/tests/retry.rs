use super::*;

async fn privilege(pool: &PgPool, role: i32, from: &str, to: &str) {
    assert_eq!(sqlx::query("UPDATE public.role_privileges SET privilege_id=(SELECT id FROM public.privileges WHERE code=$3)
        WHERE role_id=$1 AND privilege_id=(SELECT id FROM public.privileges WHERE code=$2)")
        .bind(role).bind(from).bind(to).execute(pool).await.unwrap().rows_affected(),1);
}

pub(super) async fn verify(
    state: &AppState,
    provider: &Provider,
    owner: (i32, i32),
    (base, token): (&str, &str),
    failed: Uuid,
    cancelled: Uuid,
) {
    let pool = &state.pool;
    let callback = base.strip_suffix("/api/processes").unwrap();
    let starts = provider.starts.load(Ordering::SeqCst);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let retry = |id: Uuid| {
        client
            .post(format!("{base}/runs/{id}/retry"))
            .bearer_auth(token)
            .send()
    };

    // Independent manual retries have distinct invocation identities, even
    // inside the usual content-based deduplication window.
    let (a, b) = tokio::join!(retry(failed), retry(failed));
    privilege(pool, owner.1, "PROCESS_LAUNCH", "PROCESS_ADMIN").await;
    let mut ids = Vec::new();
    for (source, response) in [
        (failed, a),
        (failed, b),
        (cancelled, retry(cancelled).await),
    ] {
        let response = response.unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let receipt = response.json::<Value>().await.unwrap();
        assert_eq!(receipt["workflow_id"], provider.workflow);
        assert_eq!(receipt["status"], "queued");
        assert_eq!(receipt["deduplicated"], false);
        let id = Uuid::parse_str(receipt["run_id"].as_str().unwrap()).unwrap();
        assert!(!ids.contains(&id));
        ids.push(id);
        let job=sqlx::query_scalar::<_,i32>(
            "SELECT j.id FROM public.process_runs r JOIN public.process_start_jobs j ON j.run_id=r.id
             JOIN public.process_runs s ON s.id=$2
             JOIN public.process_run_events e ON e.run_id=s.id AND e.event_type='run.retried'
                AND e.payload->>'new_run_id'=r.id::text
             WHERE r.id=$1 AND s.status=$3 AND r.process_id=s.process_id
               AND r.launcher_agent_id=s.launcher_agent_id AND r.input=s.input
               AND r.work_id IS NOT DISTINCT FROM s.work_id AND r.requester_user_id=$4
               AND r.callback_token<>s.callback_token AND r.correlation_id<>s.correlation_id
               AND r.idempotency_key LIKE ('retry:'||s.id::text||':%')
               AND r.launch_snapshot->>'external_dispatch_role_id'=$5 AND j.status='pending'"
        ).bind(id).bind(source).bind(if source==failed {"error"} else {"cancelled"})
        .bind(owner.0).bind(owner.1.to_string()).fetch_one(pool).await.unwrap();
        assert!(dispatch(state, callback, job).await.unwrap());
        assert!(!dispatch(state, callback, job).await.unwrap());
        assert_eq!(
            outcome(pool, id).await,
            ("running".into(), "done".into(), 1)
        );
    }
    // Changing privileges after ordinary admission must still prevent delivery.
    let (ordinary, job) = duplicate(pool, cancelled, json!({})).await;
    sqlx::query("UPDATE public.process_runs SET idempotency_key=$2 WHERE id=$1")
        .bind(ordinary)
        .bind(format!("retry:{failed}:synthetic"))
        .execute(pool)
        .await
        .unwrap();
    assert!(dispatch(state, callback, job).await.unwrap());
    assert_eq!(
        outcome(pool, ordinary).await,
        ("error".into(), "failed".into(), 1)
    );
    assert_eq!(provider.starts.load(Ordering::SeqCst), starts + 3);
    ids.push(ordinary);
    privilege(pool, owner.1, "PROCESS_ADMIN", "PROCESS_LAUNCH").await;
    sqlx::query("DELETE FROM public.process_runs WHERE id=ANY($1)")
        .bind(ids)
        .execute(pool)
        .await
        .unwrap();
}
