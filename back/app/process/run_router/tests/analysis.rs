use super::*;

pub(super) async fn request(
    client: &Client,
    base: &str,
    run: Uuid,
    token: &str,
    expected: StatusCode,
) -> Value {
    let response = client
        .post(format!("{base}/runs/{run}/analyze"))
        .bearer_auth(token)
        .header(header::ACCEPT_LANGUAGE, "fr-FR")
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(status, expected, "{body}");
    body
}

pub(super) async fn verify(
    pool: &PgPool,
    client: &Client,
    base: &str,
    run: Uuid,
    [owner, reader, denied, admin]: [String; 4],
) {
    request(client, base, run, &denied, StatusCode::FORBIDDEN).await;
    for bearer in [&reader, &admin] {
        request(client, base, run, bearer, StatusCode::NOT_FOUND).await;
    }
    let stored = || {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT analysis FROM public.process_runs WHERE id=$1",
        )
        .bind(run)
        .fetch_one(pool)
    };
    assert!(stored().await.unwrap().is_none());
    let active = request(client, base, run, &owner, StatusCode::OK).await;
    assert_eq!(active["status"], "running");
    assert_eq!(active["recommendations"], json!([]));
    sqlx::query(
        "UPDATE public.process_runs SET status='error',error_code='unauthorized',
        started_at=now()-interval '5 seconds', finished_at=now() WHERE id=$1",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();
    for (event, payload) in [
        ("agent.called", json!({"target_code":"synthetic"})),
        ("engine.failed", json!({"node_name":"Send"})),
        ("engine.event", json!({"node_name":"Send","status":"error"})),
        ("engine.event", json!({"error":{"node_name":"Prepare"}})),
        (
            "engine.event",
            json!({"node_name":"Ignore","status":"success"}),
        ),
    ] {
        sqlx::query(
            "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
            VALUES($1,'fixture',$2,$3)",
        )
        .bind(run)
        .bind(event)
        .bind(payload)
        .execute(pool)
        .await
        .unwrap();
    }
    let result = request(client, base, run, &owner, StatusCode::OK).await;
    assert_eq!(result["run_id"], json!(run));
    assert_eq!(result["success"], false);
    assert_eq!(result["summary"], "Le processus s’est terminé en erreur.");
    assert_eq!(result["duration_seconds"].as_f64(), Some(5.0));
    assert_eq!(result["failed_steps"], json!(["Prepare", "Send"]));
    assert_eq!(result["agent_calls"], json!([{"target_code":"synthetic"}]));
    let calls = result["llm_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["model"], "model");
    assert_eq!(calls[0]["status"], "completed");
    assert_eq!(calls[0].as_object().unwrap().len(), 5);
    assert_eq!(
        result["recommendations"],
        json!([
            "Vérifier la configuration et les données d’entrée avant de relancer.",
            "Vérifier la disponibilité et les identifiants du moteur de processus.",
        ])
    );
    for private in [
        "private prompt",
        "synthetic-callback-token",
        "opaque",
        "launch_snapshot",
    ] {
        assert!(!result.to_string().contains(private));
    }
    assert_eq!(stored().await.unwrap(), Some(result));
}

pub(super) async fn revoke_during_read(
    pool: &PgPool,
    client: &Client,
    base: &str,
    run: Uuid,
    grant: Uuid,
    token: &str,
) {
    // Let admission see the grant, then commit its withdrawal while the
    // request is waiting for the run lock. No report may be published.
    let mut tx = pool.begin().await.unwrap();
    let before: Option<Value> = sqlx::query_scalar(
        "SELECT analysis FROM public.process_runs WHERE id=$1 FOR NO KEY UPDATE",
    )
    .bind(run)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let revoke = async {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_locks
                     WHERE NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                if blocked { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
            .bind(grant)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    tokio::join!(
        request(client, base, run, token, StatusCode::NOT_FOUND),
        revoke
    );
    let after: Option<Value> =
        sqlx::query_scalar("SELECT analysis FROM public.process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(after, before);
}
