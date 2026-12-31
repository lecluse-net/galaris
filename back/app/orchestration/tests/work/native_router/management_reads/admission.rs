use super::*;

/// Imported drafts must keep their scope, message provenance and redaction.
/// Clients cannot supply the scheduler's lineage or execution fields.
pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner_token: &str,
    agents: &[i32],
    private: Uuid,
) {
    let command = |work: Uuid, operation: &str| {
        client
            .post(format!("{base}/{work}/{operation}"))
            .bearer_auth(owner_token)
    };
    let read_path = |path: &str| client.get(format!("{base}{path}")).bearer_auth(owner_token);
    let create = |body: Value| {
        client
            .post(base)
            .bearer_auth(owner_token)
            .header("x-editorial-profile-version", "1")
            .json(&body)
    };
    let forged = [
        json!({"requester_agent_id":agents[1]}),
        json!({"source_work_id":private}),
        json!({"parent_id":private}),
        json!({"data":{"execution_scope":{"grants":[{"target":"forged"}]}}}),
        json!({"data":{"parent_id":private}}),
        json!({"data":{"source_work_id":private}}),
        json!({"data":{"requester_agent_id":agents[1]}}),
    ];
    for links in &forged {
        let mut payload = json!({"label":"Synthetic hidden origin","agent_id":agents[0],"objective":"<p>Inspect.</p>"});
        payload
            .as_object_mut()
            .unwrap()
            .extend(links.as_object().unwrap().clone());
        assert_eq!(
            create(payload).send().await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "create accepted {links}"
        );
    }
    assert_eq!(
        create(json!({"label":"Retired approval","objective":"<p>First</p>","agent_id":agents[0],"auto_approve":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let draft_id = Uuid::new_v4();
    let source_id = Uuid::new_v4();
    let delegated_id = Uuid::new_v4();
    let trigger = Uuid::new_v4();
    let file = Uuid::new_v4();
    let original = "<p>First</p>";
    let draft_scope = native_create::draft_scope(draft_id, original, 1);
    let messages = native_create::normalize_messages(&[json!({"text":"Synthetic file",
        "file_ids":[file],"room_external_id":"my room","service_code":"sample"})])
    .unwrap();
    // Load the historical shapes directly. Editing the objectives through
    // the current API must replace stale grants and inherit the parent's scope.
    sqlx::query("INSERT INTO public.work
        (id,agent_id,requester_user_id,created_by,updated_by,label,objective,objective_media_type,
         status,paused,ai,cost,data,revision,effort)
        SELECT $1,id,user_id,user_id,user_id,'Synthetic draft',$3,'text/html',
          'CREATE',true,false,0,$4,1,'standard' FROM public.agents WHERE id=$2")
        .bind(draft_id).bind(agents[0]).bind(original)
        .bind(json!({"execution_scope":draft_scope,"_original_demand":original,"language":"en","pause_reasons":["user"]}))
        .execute(pool).await.unwrap();
    let edit = |id: Uuid, objective: &str| {
        client
            .put(format!("{base}/{id}"))
            .bearer_auth(owner_token)
            .header("x-editorial-profile-version", "1")
            .json(&json!({"expected_revision":1,"objective":objective}))
    };
    let draft = response(read_path(&format!("/{draft_id}")), StatusCode::OK).await;
    for mut patch in forged {
        patch["expected_revision"] = json!(1);
        patch["objective"] = json!("<p>Invalid update.</p>");
        let response = client
            .put(format!("{base}/{draft_id}"))
            .bearer_auth(owner_token)
            .header("x-editorial-profile-version", "1")
            .json(&patch)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "update accepted {patch}");
    }
    // Both mail views must retain the whole authorized lineage. The extra
    // branch belongs to another agent owner, even though its requester matches.
    let mut tx = pool.begin().await.unwrap();
    let owner: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(agents[0])
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let branches: Vec<(Uuid, i32)> = sqlx::query_as(
        "INSERT INTO public.work
            (id,agent_id,parent_id,requester_user_id,label,objective_media_type,status,ai,cost,data)
         SELECT gen_random_uuid(),CASE WHEN i=502 THEN $2 ELSE $1 END,$3,$4,
                'Synthetic mail branch','text/html','SUCCESS',false,0,'{}'::jsonb
         FROM generate_series(1,502) AS n(i) RETURNING id,agent_id",
    )
    .bind(agents[0])
    .bind(agents[1])
    .bind(draft_id)
    .bind(owner)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    let ids: Vec<_> = branches.iter().map(|(id, _)| *id).collect();
    let foreign = branches
        .iter()
        .find(|(_, agent)| *agent == agents[1])
        .unwrap()
        .0;
    let requested = crate::app::work::requested_mail_operations(&mut tx, &ids, owner, false)
        .await
        .unwrap();
    let linked = crate::app::work::mail_operations(&mut tx, &[draft_id], agents[0], Some(owner))
        .await
        .unwrap();
    assert_eq!(requested.len(), 501);
    assert_eq!(linked.len(), 502);
    assert!(
        requested
            .iter()
            .chain(&linked)
            .all(|(id, _)| *id != foreign)
    );
    tx.rollback().await.unwrap();
    let edited = response(edit(draft_id, "<p>Review docs://item</p>"), StatusCode::OK).await;
    let activity: Vec<Value> = client
        .post(format!("{base}/activity"))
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
    sqlx::query("INSERT INTO public.work
        (id,agent_id,requester_user_id,label,objective,objective_media_type,status,ai,cost,data,
         revision,effort,message_group_id,reasoning_effort_override)
        SELECT $1,id,user_id,'Synthetic calendar work','<p>First</p>','text/html','CREATE',false,0,$3,
               1,'standard','synthetic-room','high' FROM public.agents WHERE id=$2")
        .bind(source_id).bind(agents[0])
        .bind(json!({"calendar_trigger_id":trigger,"execution_scope":{"grants":[{"target":"forged"}]},
                     "_original_demand":"forged","scope_preflights":[{"tool":"forged"}]}))
        .execute(pool).await.unwrap();
    let source = response(
        edit(source_id, "<p>Inspect the calendar.</p>"),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        source["data"]["execution_scope"]["grants"][0]["capability"],
        "messenger.send"
    );
    assert_eq!(
        source["data"]["execution_scope"]["grants"][0]["target"],
        "messenger://room/synthetic-room"
    );
    assert!(!source.to_string().contains("forged"));
    sqlx::query("INSERT INTO public.work
        (id,agent_id,requester_user_id,requester_agent_id,label,objective,objective_media_type,status,
         ai,cost,data,revision,effort,source_work_id,parent_id,messages,reasoning_effort_override)
        SELECT $1,agent_id,requester_user_id,agent_id,'Synthetic child','<p>First</p>','text/html',
            'CREATE',false,0,$2,1,'standard',id,$3,$4,reasoning_effort_override
            FROM public.work WHERE id=$5")
        .bind(delegated_id).bind(json!({"calendar_trigger_id":trigger,"delegated":true}))
        .bind(draft_id).bind(messages).bind(source_id).execute(pool).await.unwrap();
    let delegated = response(
        edit(delegated_id, "<p>Inspect docs://unrelated</p>"),
        StatusCode::OK,
    )
    .await;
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
    let snapshot = || {
        client
            .post(format!("{base}/activity"))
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
    // Keep distinct runtimes and every completed operation. The original
    // cumulative pair must still appear only once, in chronological order.
    let prefix = "call".repeat(130);
    for number in 3_i32..=6 {
        let count = if number == 6 { 41 } else { 1 };
        let effects: Vec<_> = (0..count)
            .map(|index| {
                json!({"status":"completed","tool_name":"file_read",
                    "id":format!("{prefix}-{index}"),"tool_call_id":format!("{prefix}-{index}"),
                    "result":{"index":index,"password":"hidden-test-secret"}})
            })
            .collect();
        let record = json!({"agent_checkpoint":{"driver_code":"internal",
            "runtime_run_id":format!("sample-{number}"),"status":"interrupted",
            "data":{"effects":effects}}});
        sqlx::query("INSERT INTO public.work_attempts
            (id,work_id,attempt_number,phase,status,worker_id,lease_token,started_at,finished_at,data)
            VALUES($1,$2,$3,'DISPATCH','CANCELLED','synthetic-worker',$4,
                   (SELECT min(applied_at) FROM public.work_amendments WHERE work_id=$2),now(),$5)")
            .bind(Uuid::new_v4()).bind(draft_id).bind(number).bind(Uuid::new_v4()).bind(record)
            .execute(pool).await.unwrap();
    }
    let complete: Vec<Value> = snapshot()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let all = complete[0]["amended_tool_history"].as_array().unwrap();
    assert_eq!(all.len(), 45);
    assert_eq!(all[0], history[0]);
    assert!(!complete[0].to_string().contains("hidden-"));
    for (index, row) in all[4..].iter().enumerate() {
        let message = &row["message"];
        assert_eq!(message["tool_result"]["index"], index);
        assert_eq!(message["tool_result"]["password"], "[REDACTED]");
        assert_eq!(message["stream_id"], format!("sample-6:{prefix}-{index}"));
        assert_eq!(
            message["tool_call_external_id"],
            format!("{prefix}-{index}")
        );
    }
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
    // An explicit retry creates a new demand without reviving the legacy worker.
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
    let replacement: Value = command(draft_id, "retry")
        .json(&json!({"expected_revision":forced["revision"]}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let next: Uuid = serde_json::from_value(replacement["id"].clone()).unwrap();
    assert_ne!(next, draft_id);
    let source: Uuid = sqlx::query_scalar("SELECT (data->>'retry_of')::uuid FROM work WHERE id=$1")
        .bind(next).fetch_one(pool).await.unwrap();
    assert_eq!(source, draft_id);
    assert_eq!(
        command(draft_id, "retry")
            .json(&json!({"expected_revision":forced["revision"]}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .delete(format!("{base}/{draft_id}"))
            .bearer_auth(owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        read_path(&format!("/{draft_id}"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM public.work WHERE id IN ($1, $2)")
        .bind(draft_id)
        .bind(next)
        .execute(pool)
        .await
        .unwrap();
}
