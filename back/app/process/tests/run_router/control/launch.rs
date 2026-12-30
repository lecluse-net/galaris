use super::*;
#[path = "launch/rest.rs"]
mod rest;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_http_launch_executes_frozen_plan_and_replays() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("launch-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let other = user(
        &pool,
        format!("launch-other-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let denied = user(
        &pool,
        format!("launch-denied-{marker}"),
        Some("PROCESS_READ"),
    )
    .await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let other_marker = Uuid::new_v4().simple().to_string();
    let (other_agent, _, _) = seed_definition(&pool, other.id, &other_marker).await;
    // The human owns the definition. Its launcher has no separate grant.
    sqlx::query("UPDATE public.process_definitions SET agent_id=NULL,owner_user_id=$2 WHERE id=$1")
        .bind(definition)
        .bind(owner.id)
        .execute(&pool)
        .await
        .unwrap();
    let browser = ControlServer::start(&pool).await;
    let code = format!("realtime-process-{marker}");
    let endpoint = format!("{}/internal/definitions/{code}/runs", browser.root);
    let send = |user: &User, body: &Value| {
        browser
            .http
            .post(&endpoint)
            .bearer_auth(user.token(&browser.key))
            .json(body)
            .send()
    };
    let input = json!({"amount":{"type":"int","value":12}});
    let launch = json!({"agent_id":agent,"input":input,"idempotency_key":" explicit ","start_event_id":"Start"});
    for (user, request) in [
        (&denied, launch.clone()),
        (&other, launch.clone()),
        (&other, json!({"agent_id":other_agent})),
    ] {
        assert_eq!(
            send(user, &request).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    for request in [
        json!({"agent_id":agent,"bpmn_participant":{"id":"unknown","collaboration":"group"}}),
        json!({"agent_id":agent,"start_event_id":"Missing"}),
        json!({"agent_id":agent,"input":{"amount":{"type":"int","value":"invalid"}}}),
        json!({"agent_id":agent,"actor_assignments":{"unknown":1}}),
    ] {
        assert_eq!(
            send(&owner, &request).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let (a, b) = tokio::join!(send(&owner, &launch), send(&owner, &launch));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.status(), StatusCode::ACCEPTED);
    assert_eq!(b.status(), StatusCode::ACCEPTED);
    let a = a.json::<Value>().await.unwrap();
    let b = b.json::<Value>().await.unwrap();
    assert_eq!(a["run_id"], b["run_id"]);
    assert_ne!(a["deduplicated"], b["deduplicated"]);
    assert_eq!(a["tool"], "galaris");
    assert_eq!(a["workflow_id"], code);
    let run = Uuid::parse_str(a["run_id"].as_str().unwrap()).unwrap();
    let keyless = json!({"agent_id":agent,"input":input,"start_event_id":"Start"});
    let repeated = send(&owner, &keyless)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(repeated["run_id"], a["run_id"]);
    assert_eq!(repeated["deduplicated"], true);

    // A replay holds the requester's authorization locks until commit. It
    // must not also lock the existing run, since the worker locks the run
    // before checking that same authorization.
    {
        use crate::app::process::native_launch::{admit_in, authorize_launch};
        let actor = Actor {
            user: crate::core::user::profile(&pool, owner.id).await.unwrap(),
            role_id: Some(owner.role),
            web_session: false,
            session_family: None,
            auth_version: 0,
            api_token_label: None,
            api_token_hash: None,
        };
        let mut replay = pool.begin().await.unwrap();
        let (id, row, archived) =
            authorize_launch(&mut replay, &actor, &Default::default(), &code, agent)
                .await.unwrap();
        let receipt = Box::pin(admit_in(&mut replay, &actor, agent, id, row, input.as_object().unwrap(),
            Some("explicit"), Some("Start"), None, archived, None, None, None, &[], None)).await.unwrap();
        assert!(receipt.deduplicated);
        assert_eq!(receipt.id, run);
        let mut worker = pool.begin().await.unwrap();
        let locked: Uuid = sqlx::query_scalar(
            "SELECT id FROM public.process_runs WHERE id=$1 FOR UPDATE NOWAIT",
        ).bind(run).fetch_one(&mut *worker).await.unwrap();
        assert_eq!(locked, run);
        worker.rollback().await.unwrap();
        replay.rollback().await.unwrap();
    }

    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=replace(bpmn_xml,'Start','NewStart'),revision=revision+1 WHERE id=$1")
        .bind(definition).execute(&pool).await.unwrap();
    for _ in 0..3 {
        assert!(
            scheduled_worker::step_selected(&pool, None, Some(run))
                .await
                .unwrap()
        );
    }
    let (requester, output, origins, start, jobs): (i32, Value, Value, String, i64) =
        sqlx::query_as(
            "SELECT requester_user_id,output,input_provenance,launch_snapshot->>'start_event_id',
          (SELECT count(*) FROM public.process_start_jobs j WHERE j.run_id=r.id AND j.status='done')
         FROM public.process_runs r WHERE id=$1 AND status='success'",
        )
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(requester, owner.id);
    assert_eq!(output, input);
    assert_eq!(origins["amount"]["kind"], "human");
    assert_eq!(origins["amount"]["actor_user_id"], owner.id);
    assert_eq!(start, "Start");
    assert_eq!(jobs, 1);
    sqlx::query(r#"UPDATE public.process_definitions SET bpmn_xml=replace(bpmn_xml,
        '</definitions>', '<collaboration id="team"><participant id="desk" processRef="Process"/></collaboration></definitions>') WHERE id=$1"#)
        .bind(definition).execute(&pool).await.unwrap();
    for public in [
        "lab-process-case:reserved",
        "retry:external",
        &"long".repeat(100),
    ] {
        let request = json!({"agent_id":agent,"idempotency_key":public,
            "bpmn_participant":{"id":"desk","collaboration":"team"}});
        let first = send(&owner, &request)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let second = send(&owner, &request)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(first["run_id"], second["run_id"]);
        assert_eq!(second["deduplicated"], true);
        let stored: String =
            sqlx::query_scalar("SELECT idempotency_key FROM public.process_runs WHERE id=$1")
                .bind(serde_json::from_value::<Uuid>(first["run_id"].clone()).unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_ne!(stored, public);
    }
    let new_run = send(
        &owner,
        &json!({"agent_id":agent,"idempotency_key":"pending"}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    sqlx::query("UPDATE public.process_definitions SET archived=true WHERE id=$1")
        .bind(definition)
        .execute(&pool)
        .await
        .unwrap();
    let result = send(&owner, &launch)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["run_id"], a["run_id"]);
    assert_eq!(result["status"], "success");
    assert_eq!(
        send(&owner, &json!({"agent_id":agent}))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let pending = Uuid::parse_str(new_run["run_id"].as_str().unwrap()).unwrap();
    assert!(
        scheduled_worker::step_selected(&pool, None, Some(pending))
            .await
            .unwrap()
    );
    let failure: String = sqlx::query_scalar(
        "SELECT error_code FROM public.process_runs WHERE id=$1 AND status='error'",
    )
    .bind(pending)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(failure, "process_unavailable");
    browser.close().await;
}
