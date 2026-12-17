use super::*;
use crate::app::agent::execution::{self, Context, wire};

pub(super) async fn read_only_controls(editor: &Context<'_>, viewer: &Context<'_>, run: Uuid) {
    let editable = approval_checks::snapshot(editor, run).await;
    let visible = approval_checks::snapshot(viewer, run).await;
    assert!(
        editable["status"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("stop"))
    );
    assert_eq!(visible["status"]["actions"], json!([]));
    let stop = wire::Command::try_from(json!({
        "version":1,"type":"command","request_id":Uuid::new_v4(),"execution_id":run,
        "expected_revision":visible["revision"],"action":"stop"
    }))
    .unwrap();
    assert_eq!(
        execution::command(viewer, stop).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
}

pub(super) async fn await_publication(viewer: &Context<'_>, run: Uuid) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let completed: bool =
                sqlx::query_scalar("SELECT status='completed' FROM llm_inferences WHERE id=$1")
                    .bind(run)
                    .fetch_one(viewer.pool)
                    .await
                    .unwrap();
            if completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the provider result precedes Work publication");
    let pending = approval_checks::snapshot(viewer, run).await;
    assert_eq!(pending["status"]["state"], "running");
    assert!(pending.get("latest").is_none());
    assert!(!pending.to_string().contains(ANSWER_BODY));
    pending["cursor"].clone()
}

pub(super) async fn refused_publication(viewer: &Context<'_>, run: Uuid, after: Value) {
    let read = wire::Get::try_from(json!({
        "version":1,"type":"get","request_id":Uuid::new_v4(),"execution_id":run
    }))
    .unwrap();
    assert_eq!(
        execution::get(viewer, read).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
    let reconnect = wire::Observe::try_from(json!({
        "version":1,"type":"observe","request_id":Uuid::new_v4(),"execution_id":run,"after":after
    }))
    .unwrap();
    let error = execution::observe(viewer, reconnect)
        .await
        .err()
        .expect("publication was refused");
    assert_eq!(error["problem"]["code"], "forbidden");
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: &str,
    reader: &str,
    other: &str,
    provider: &Provider,
    work: Uuid,
) {
    let url = format!("{base}/{work}");
    let recovery = format!("{url}/recover-call");
    let activity = || {
        response(
            client
                .post(format!("{base}/activity"))
                .bearer_auth(owner)
                .header(CONTENT_TYPE, "application/json")
                .body(json!({"work_ids":[work]}).to_string()),
            StatusCode::OK,
        )
    };
    let launch = response(
        client.post(format!("{url}/run")).bearer_auth(owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(launch["status"], "EXEC");
    let wait_started = || async {
        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("an eligible model call started")
            .unwrap()
            .forget();
    };
    wait_started().await;
    let active = activity().await;
    assert_eq!(active[0]["call_recovery_supported"], true, "{active}");
    let run: Uuid = serde_json::from_value(active[0]["run_id"].clone()).unwrap();
    let command = |token: &str, run: Uuid, id: Uuid, version: u32| {
        client
            .post(&recovery)
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .body(
                json!({"run_id":run,"request_id":id,"expected_control_version":version})
                    .to_string(),
            )
    };
    let id = Uuid::new_v4();
    for (token, target, version, status) in [
        (reader, run, 0, StatusCode::FORBIDDEN),
        (other, run, 0, StatusCode::NOT_FOUND),
        (owner, Uuid::new_v4(), 0, StatusCode::CONFLICT),
        (owner, run, 1, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            command(token, target, id, version)
                .send()
                .await
                .unwrap()
                .status(),
            status
        );
    }
    let requested = response(command(owner, run, id, 0), StatusCode::OK).await;
    assert_eq!(
        requested,
        json!({"run_id":run,"request_id":id,"state":"requested","version":1})
    );
    assert_eq!(
        command(owner, run, Uuid::new_v4(), 0)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    wait_started().await;
    let accepted = response(command(owner, run, id, 0), StatusCode::OK).await;
    assert_eq!(
        accepted,
        json!({"run_id":run,"request_id":id,"state":"accepted","version":1})
    );
    assert_eq!(activity().await[0]["call_recovery"], accepted);
    assert_eq!(physical_calls(pool, work).await, 2);
    // Either the first connection closed locally or the remote is still
    // running. Let both finish; only the replacement may publish.
    provider.release.add_permits(2);
    let outcome = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let item = response(
                client.get(format!("{url}/full")).bearer_auth(owner),
                StatusCode::OK,
            )
            .await;
            if matches!(item["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome["status"], "SUCCESS", "{outcome}");
    assert_eq!(outcome["execution_result"]["result"], ANSWER);
    assert_eq!(attempts(pool, work).await.len(), 2);
    let replacement: Uuid = sqlx::query_scalar(
        "SELECT second.id FROM public.llm_calls first
         JOIN public.llm_calls second ON second.inference_attempt_id=first.inference_attempt_id
           AND second.work_attempt_id=first.work_attempt_id AND second.agent_run_id=first.agent_run_id
         JOIN public.llm_call_events event ON event.call_id=second.id AND event.sequence=1
           AND event.payload#>'{request,manual_recovery_of}'=to_jsonb(first.id)
         WHERE first.work_id=$1 AND first.status='cancelled' AND first.finish_reason='manual_call_recovery'
           AND second.status='completed' AND second.system_prompt=''"
    ).bind(work).fetch_one(pool).await.unwrap();
    let trace =
        crate::app::llm::store::hydrate_trace(&mut *pool.acquire().await.unwrap(), replacement)
            .await
            .unwrap()
            .unwrap();
    assert!(
        trace["system_prompt"]
            .as_str()
            .unwrap()
            .contains("interrupted the previous generation")
    );
    assert_eq!(
        command(owner, run, id, 0).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(physical_calls(pool, work).await, 2);
}

pub(super) async fn pause_active(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: &str,
    provider: &Provider,
    work: Uuid,
    text_only: bool,
    dispatched: bool,
) {
    let url = format!("{base}/{work}");
    let command = |action: &str| {
        response(
            client.post(format!("{url}/{action}")).bearer_auth(owner),
            StatusCode::OK,
        )
    };
    let next_call = || async {
        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("an eligible model call started")
            .unwrap()
            .forget();
    };
    let wait_status = |expected: &'static str| {
        let url = &url;
        async move {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let value = response(
                        client.get(format!("{url}/full")).bearer_auth(owner),
                        StatusCode::OK,
                    )
                    .await;
                    assert_ne!(value["status"], "ERROR", "{value}");
                    if value["status"] == expected {
                        break value;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    provider
        .release
        .forget_permits(provider.release.available_permits());
    let launch = command("run").await;
    if dispatched {
        assert!(
            matches!(
                launch["status"].as_str(),
                Some("CREATE" | "DISPATCH" | "EXEC")
            ),
            "{launch}"
        );
    } else {
        assert_eq!(launch["status"], "EXEC");
    }
    next_call().await;
    assert_eq!(command("pause").await["paused"], true);
    let paused = wait_status("DISPATCH").await;
    assert_eq!(paused["paused"], true);
    assert_eq!(command("pause").await["revision"], paused["revision"]);
    assert_eq!(physical_calls(pool, work).await, 1 + i64::from(dispatched));
    let before = attempts(pool, work).await;
    assert_eq!(before[1].status, "CANCELLED");
    assert_eq!(before[1].data["native_text_only"] == true, text_only);
    if dispatched {
        // A manual resume may release an agent's hold along with the user's.
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{pause_reasons}',$2) WHERE id=$1")
            .bind(work)
            .bind(json!(["user", format!("agent:1:{work}")]))
            .execute(pool)
            .await
            .unwrap();
    }
    let ready = command("resume").await;
    assert_eq!(ready["paused"], false);
    tokio::select! {
        _=next_call()=>{},
        terminal=wait_status("SUCCESS")=>panic!("Work settled before the resumed call: {terminal}"),
    }
    provider.release.add_permits(2);
    let finished = wait_status("SUCCESS").await;
    assert_eq!(finished["execution_result"]["result"], ANSWER);
    assert_eq!(finished["dispatch_result"], paused["dispatch_result"]);
    assert_eq!(
        finished["dispatch_result"]["decision_inference"].is_object(),
        dispatched
    );
    let after = attempts(pool, work).await;
    assert_eq!(after.len(), 3);
    assert_eq!(before, after[..2]);
    assert_ne!(after[1].lease_token, after[2].lease_token);
    for field in [
        "request_run_id",
        "model_id",
        "request_limit",
        "native_text_only",
    ] {
        assert_eq!(
            after[1].data["agent_run"][field],
            after[2].data["agent_run"][field]
        );
    }
    assert_eq!(physical_calls(pool, work).await, 2 + i64::from(dispatched));
}
