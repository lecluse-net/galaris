use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_internal_retry_replays_command_and_refreshes_internal_defaults() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("retry-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let reader = user(
        &pool,
        format!("retry-reader-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let denied = user(
        &pool,
        format!("retry-denied-{marker}"),
        Some("PROCESS_READ"),
    )
    .await;
    let (agent, definition, share) = seed_definition(&pool, owner.id, &marker).await;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id) VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(share)
    .bind(reader.id)
    .execute(&pool)
    .await
    .unwrap();
    // An internal variable gets a new default after the original launch.
    sqlx::query(r#"UPDATE public.process_definitions SET bpmn_xml=replace(
        bpmn_xml,'12}}]','12}},{"name":"rate","type":"int","nullable":false,"default":{"type":"int","value":35}}]')
        WHERE id=$1"#).bind(definition).execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let source = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
        .await
        .unwrap().0;
    tx.commit().await.unwrap();

    let browser = ControlServer::start(&pool).await;
    let base = format!("{}/internal/runs/{source}", browser.root);
    let bearer = owner.token(&browser.key);
    let send = |token: &str, body: Option<Value>| {
        let request = browser
            .http
            .post(format!("{base}/retry"))
            .bearer_auth(token);
        if let Some(data) = body {
            request.json(&data)
        } else {
            request
        }
        .send()
    };
    for (who, status) in [
        (&denied, StatusCode::FORBIDDEN),
        (&reader, StatusCode::FORBIDDEN),
        (&owner, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        assert_eq!(
            send(&who.token(&browser.key), None).await.unwrap().status(),
            status
        );
    }
    browser
        .http
        .post(format!("{base}/cancel"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let revision: i32 = sqlx::query_scalar(
        r#"UPDATE public.process_definitions SET
        bpmn_xml=replace(replace(bpmn_xml,'"value":35','"value":48'),'"value":12','"value":17'),
        revision=revision+1 WHERE id=$1 RETURNING revision"#,
    )
    .bind(definition)
    .fetch_one(&pool)
    .await
    .unwrap();
    for invalid in [
        json!({"mode":"continue","revision":revision}),
        json!({"mode":"restart","command_key":"invalid"}),
        json!({"mode":"restart","revision":0}),
        json!([]),
        json!({"input":{"amount":10}}),
    ] {
        assert_eq!(
            send(&bearer, Some(invalid)).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let key = Uuid::new_v4();
    let restart = || send(&bearer, Some(json!({"mode":"restart","command_key":key})));
    for reason in ["remote_python_stop_unconfirmed", "effect_outcome_unknown"] {
        sqlx::query("UPDATE public.process_runs SET error_code=$2 WHERE id=$1")
            .bind(source).bind(reason).execute(&pool).await.unwrap();
        assert_eq!(restart().await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    sqlx::query("UPDATE public.process_runs SET error_code=NULL WHERE id=$1")
        .bind(source).execute(&pool).await.unwrap();
    let (first, second) = tokio::join!(restart(), restart());
    let mut results = Vec::new();
    for response in [first.unwrap(), second.unwrap()] {
        let status = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "queued");
        assert_eq!(body["tool"], "galaris");
        results.push(body);
    }
    assert_eq!(results[0]["run_id"], results[1]["run_id"]);
    assert_ne!(results[0]["deduplicated"], results[1]["deduplicated"]);
    let id = Uuid::parse_str(results[0]["run_id"].as_str().unwrap()).unwrap();
    assert_ne!(id, source);
    let rows: Vec<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT id,status,input FROM public.process_runs WHERE process_id=$1 ORDER BY id=$2 DESC",
    )
    .bind(definition)
    .bind(source)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        (
            source,
            "cancelled".into(),
            json!({
                "amount":{"type":"int","value":12},"rate":{"type":"int","value":35}
            })
        )
    );
    assert_eq!(
        rows[1],
        (
            id,
            "queued".into(),
            json!({
                "amount":{"type":"int","value":12},"rate":{"type":"int","value":48}
            })
        )
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT requester_user_id=$2 AND launcher_agent_id=$3 AND idempotency_key=$4
           AND launch_snapshot->>'retry_source'=$5
           AND (launch_snapshot#>>'{definition,revision}')::int=$6
           AND (SELECT count(*) FROM public.process_start_jobs WHERE run_id=$1)=1
         FROM public.process_runs WHERE id=$1"
        )
        .bind(id)
        .bind(owner.id)
        .bind(agent)
        .bind(format!("retry:{source}:restart:{key}"))
        .bind(source.to_string())
        .bind(revision)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    for _ in 0..3 {
        assert!(scheduled_worker::step(&pool).await.unwrap());
    }
    let replay = restart()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(replay["run_id"], json!(id));
    assert_eq!(replay["deduplicated"], true);
    assert_eq!(replay["status"], "success");
    sqlx::query("UPDATE public.process_definitions SET archived=true WHERE id=$1")
        .bind(definition)
        .execute(&pool)
        .await
        .unwrap();
    let replay = restart()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(replay["run_id"], json!(id));
    assert_eq!(replay["deduplicated"], true);
    assert!(
        send(&bearer, Some(json!({"command_key":Uuid::new_v4()})))
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    browser.close().await;
}
