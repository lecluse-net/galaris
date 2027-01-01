use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_run_events_serialize_replays_and_protect_armed_waits() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("process-events-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let guest = user(
        &pool,
        format!("process-events-guest-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let mut tx = pool.begin().await.unwrap();
    let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
        .await
        .unwrap().0;
    sqlx::query("DELETE FROM public.process_start_jobs WHERE run_id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE public.process_runs SET status='running',
        engine_metadata=jsonb_set(engine_metadata,'{native,wait_refresh_at}','\"2099-01-01T00:00:00Z\"') WHERE id=$1")
        .bind(run).execute(&mut *tx).await.unwrap();
    let wait = json!({"name":"approved","correlation":"order-1","node_key":"approval"});
    let occurrence = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,context)
        VALUES($1,$2,'approval','approval','waiting',$3)",
    )
    .bind(occurrence)
    .bind(run)
    .bind(json!({"pending_waits":[wait,wait]}))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let browser = ControlServer::start(&pool).await;
    let owner = owner.token(&browser.key);
    let guest = guest.token(&browser.key);
    let url = format!("{}/internal/runs/{run}/events", browser.root);
    let post =
        |token: &str, body: &Value| browser.http.post(&url).bearer_auth(token).json(body).send();
    let id = Uuid::new_v4();
    let body = json!({"event_id":id,"name":"approved","correlation":" order-1 "});
    let other = json!({"event_id":id,"name":"approved","correlation":"order-2"});
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(
        post(&guest, &body).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(post(&owner, &body).await.unwrap().status(), invalid);
    sqlx::query("UPDATE public.process_node_runs SET context=$2 WHERE id=$1")
        .bind(occurrence)
        .bind(json!({"pending_waits":[wait]}))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(post(&owner, &other).await.unwrap().status(), invalid);
    for forbidden in [
        json!({"event_id":id,"completion_activity":occurrence}),
        json!({"event_id":id,"signal_ref":{"id":"signal","namespace":"urn:sample"}}),
        json!({"event_id":id,"name":"approved","correlation":"order-1","payload":{"type":"int","value":2}}),
    ] {
        assert_eq!(post(&owner, &forbidden).await.unwrap().status(), invalid);
    }
    let (a, b) = tokio::join!(post(&owner, &body), post(&owner, &body));
    let expected = json!({"run_id":run,"occurrence_id":occurrence,"node_key":"approval"});
    for result in [a, b] {
        let response = result.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap(), expected);
    }
    let (wake,meta,total):(Value,Value,i64)=sqlx::query_as(
        "SELECT n.context->'wake_receipt',r.engine_metadata,
        (SELECT count(*) FROM public.process_run_events e WHERE e.run_id=r.id AND e.event_type='run.signal.received')
        FROM public.process_node_runs n JOIN public.process_runs r ON r.id=n.run_id WHERE n.id=$1")
        .bind(occurrence).fetch_one(&pool).await.unwrap();
    assert_eq!(
        wake["event"],
        json!({"event_id":id,"name":"approved","correlation":"order-1"})
    );
    assert_eq!(wake["kind"], "event");
    assert_eq!(total, 1);
    assert!(meta["native"].get("wait_refresh_at").is_none());
    assert_eq!(meta.get("next_refresh_at"), Some(&Value::Null));
    let fresh = json!({"event_id":Uuid::new_v4(),"name":"approved","correlation":"order-1"});
    assert_eq!(post(&owner, &fresh).await.unwrap().status(), invalid);
    sqlx::query("UPDATE public.process_runs SET status='success' WHERE id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        post(&guest, &body).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(post(&owner, &fresh).await.unwrap().status(), invalid);
    assert_eq!(post(&owner, &other).await.unwrap().status(), invalid);
    assert_eq!(
        post(&owner, &wake["event"])
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        expected
    );
    browser.close().await;
}
