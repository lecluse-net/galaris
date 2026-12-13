use super::*;

/// A management request follows the complete coexistence journey. Keep this
/// separate from the standalone owner assertions and share the scoped fixture.
pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    pilot: &str,
    owner_token: &str,
    agents: &[i32],
    private: Uuid,
) {
    let command = |work: Uuid, operation: &str| {
        client
            .post(format!("{pilot}/{work}/{operation}"))
            .bearer_auth(owner_token)
    };
    let pilot_get = |path: &str| {
        client
            .get(format!("{pilot}{path}"))
            .bearer_auth(owner_token)
    };
    let create = |body: Value| {
        client
            .post(pilot)
            .bearer_auth(owner_token)
            .header("x-editorial-profile-version", "1")
            .json(&body)
    };
    for links in [
        json!({"requester_agent_id":agents[1]}),
        json!({"source_work_id":private}),
        json!({"parent_id":private}),
    ] {
        let mut payload = json!({"label":"Synthetic hidden origin","agent_id":agents[0]});
        payload
            .as_object_mut()
            .unwrap()
            .extend(links.as_object().unwrap().clone());
        assert_eq!(
            create(payload).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        create(json!({"label":"Retired approval","agent_id":agents[0],"auto_approve":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let draft:Value=client.post(pilot).bearer_auth(owner_token)
        .header("x-editorial-profile-version","1")
        .json(&json!({"label":"Synthetic draft","objective":"<p>First</p>","agent_id":agents[0],"paused":true}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let draft_id: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    let edited: Value = client
        .put(format!("{pilot}/{draft_id}"))
        .bearer_auth(owner_token)
        .header("x-editorial-profile-version", "1")
        .json(
            &json!({"expected_revision":draft["revision"],"objective":"<p>Review docs://item</p>"}),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let activity: Vec<Value> = client
        .post(format!("{pilot}/activity"))
        .bearer_auth(owner_token)
        .json(&json!({"work_ids":[draft_id,private]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0]["execution_scope"]["grant_count"], 1);
    assert_eq!(activity[0]["execution_scope"]["revision"], 2);
    assert_eq!(activity[0]["operational"]["amendable"], true);
    let trigger = Uuid::new_v4();
    let source:Value=create(json!({"label":"Synthetic calendar work","agent_id":agents[0],
        "status":"SUCCESS","reasoning_effort_override":"high","message_group_id":"synthetic-room",
        "data":{"calendar_trigger_id":trigger,"execution_scope":{"grants":[{"target":"forged"}]},
            "_original_demand":"forged","scope_preflights":[{"tool":"forged"}],"objective_blocker":"forged"}
    })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(
        source["data"]["execution_scope"]["grants"][0]["capability"],
        "messenger.send"
    );
    assert_eq!(
        source["data"]["execution_scope"]["grants"][0]["target"],
        "messenger://room/synthetic-room"
    );
    assert!(!source.to_string().contains("forged"));
    let file = Uuid::new_v4();
    let delegated:Value=create(json!({"label":"Synthetic child","agent_id":agents[0],"requester_agent_id":agents[0],
        "source_work_id":source["id"],"parent_id":draft_id,"objective":"<p>Inspect docs://unrelated</p>",
        "messages":[{"text":"Synthetic file","file_ids":[file],"room_external_id":"my room","service_code":"sample"}],
        "data":{"delegated":true}})).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(delegated["reasoning_effort_override"], "high");
    assert_eq!(delegated["data"]["calendar_trigger_id"], json!(trigger));
    assert_eq!(
        delegated["data"]["execution_scope"],
        edited["data"]["execution_scope"]
    );
    assert_eq!(
        delegated["messages"][0]["attachments"][0]["uri"],
        format!("sample://my%20room/{file}")
    );
    let delegated_id: Uuid = serde_json::from_value(delegated["id"].clone()).unwrap();
    let source_id: Uuid = serde_json::from_value(source["id"].clone()).unwrap();
    let snapshot = || {
        client
            .post(format!("{pilot}/activity"))
            .bearer_auth(owner_token)
            .json(&json!({"work_ids":[draft_id]}))
    };
    let active: Vec<Value> = snapshot()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let operations = &active[0]["operational"];
    assert_eq!(operations["amendment_application"], "after_children");
    assert_eq!(operations["waits"][0]["kind"], "DELEGATED_WORK");
    assert_eq!(
        operations["waits"][0]["question"],
        "Inspect docs://unrelated"
    );
    sqlx::query("UPDATE public.work SET status='SUCCESS' WHERE id=$1")
        .bind(delegated_id)
        .execute(pool)
        .await
        .unwrap();
    let settled: Vec<Value> = snapshot()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        settled[0]["operational"]["amendment_application"],
        "immediate"
    );
    assert_eq!(settled[0]["operational"]["waits"], json!([]));
    sqlx::query("DELETE FROM public.work WHERE id=ANY($1)")
        .bind(&[delegated_id, source_id][..])
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        command(draft_id, "cancel")
            .json(&json!({"expected_revision":draft["revision"]}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    // A resumed attempt on the same runtime carries cumulative effects. A
    // reconnect must expose the recorded tool only once, without the journal.
    let runtime = Uuid::new_v4();
    sqlx::query("UPDATE public.work SET data=data || $2 WHERE id=$1")
        .bind(draft_id)
        .bind(
            json!({"amendment_count":1,"_agent_run_identity":{"driver_code":"internal",
            "request_run_id":runtime}}),
        )
        .execute(pool)
        .await
        .unwrap();
    let latest = Uuid::new_v4();
    for (number, attempt_id) in [(1_i32, Uuid::new_v4()), (2, latest)] {
        let record = json!({"agent_checkpoint":{"driver_code":"internal","runtime_run_id":"sample",
            "status":"interrupted","data":{"effects":[
                {"status":"completed","tool_name":"mcp__galaris__file_create","tool_call_id":"synthetic-call",
                    "arguments":{"token":"hidden-test-secret"},
                    "result":r#"{"uri":"sample://file","access_token":"hidden-test-secret"}"#},
                {"status":"started","tool_name":"hidden-incomplete-tool"}]}},
            "live_activity":{"run_id":runtime,"attempt_id":attempt_id,"sequence":number,
                "result":{"prompt":"hidden-test-prompt","messages":[{"type":"tool","content":"Synthetic preview",
                    "tool_result":{"secret":"hidden-test-secret"}}]},"last_activity_at":"2026-02-01T10:00:00Z"},
            "runtime_activity":{"run_id":runtime,"at":"2026-02-01T10:00:01Z"}});
        sqlx::query("INSERT INTO public.work_attempts
            (id,work_id,attempt_number,phase,status,worker_id,lease_token,started_at,finished_at,data)
            VALUES($1,$2,$3,'DISPATCH','CANCELLED','synthetic-worker',$4,now()-interval '5 seconds',now(),$5)")
            .bind(attempt_id).bind(draft_id).bind(number).bind(Uuid::new_v4()).bind(record)
            .execute(pool).await.unwrap();
    }
    sqlx::query("INSERT INTO public.work_amendments
        (id,work_id,source_kind,source_id,idempotency_key,disposition,instruction,applied_at)
        VALUES($1,$2,'conversation_round','synthetic',$3,'AMEND_CURRENT','Synthetic addition',now())")
        .bind(Uuid::new_v4()).bind(draft_id).bind(draft_id.to_string()).execute(pool).await.unwrap();
    let resumed: Vec<Value> = snapshot()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!resumed[0].to_string().contains("hidden-"));
    assert_eq!(resumed[0]["live"]["sequence"], 2);
    assert_eq!(resumed[0]["last_activity_at"], "2026-02-01T10:00:01Z");
    let history = resumed[0]["amended_tool_history"].as_array().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["attempt_id"], json!(latest));
    assert_eq!(history[0]["message"]["tool_name"], "file_create");
    assert_eq!(
        history[0]["message"]["tool_arguments"]["token"],
        "[REDACTED]"
    );
    assert_eq!(
        history[0]["message"]["tool_result"],
        json!({"uri":"sample://file","access_token":"[REDACTED]"})
    );
    sqlx::query("DELETE FROM public.work_attempts WHERE work_id=$1")
        .bind(draft_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.work_amendments WHERE work_id=$1")
        .bind(draft_id)
        .execute(pool)
        .await
        .unwrap();
    let stopped: Value = command(draft_id, "cancel")
        .json(&json!({"expected_revision":edited["revision"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stopped["status"], "ERROR");
    let retry: Value = command(draft_id, "retry")
        .json(&json!({"expected_revision":stopped["revision"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(retry["status"], "DISPATCH");
    let forced: Value = command(draft_id, "force-terminate")
        .json(&json!({"expected_revision":1}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(forced["status"], "ERROR");
    assert_eq!(
        client
            .delete(format!("{pilot}/{draft_id}"))
            .bearer_auth(owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        pilot_get(&format!("/{draft_id}"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM public.work WHERE id=$1")
        .bind(draft_id)
        .execute(pool)
        .await
        .unwrap();
}
