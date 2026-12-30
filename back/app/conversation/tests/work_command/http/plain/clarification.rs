use super::*;

pub(super) const OTHER_TOPIC: &str = "When does the synthetic gallery open?";
pub(super) const DEMAND: &str = "Summarize the selected synthetic exhibit.";
pub(super) const FIRST_ANSWER: &str = "Restrict the scope to the northern wing.";
pub(super) const FINAL_ANSWER: &str = "Use the synthetic pottery exhibit.";

async fn pending(pool: &PgPool, input: Uuid) -> (Uuid, i32, f64) {
    tokio::time::timeout(Duration::from_secs(22), async {
        loop {
            let question = sqlx::query_as(
                "SELECT m.id,w.attempt_count,w.cost FROM public.work w
                 JOIN public.messenger_interactions i ON w.data->'native_clarification'=to_jsonb(i.id)
                 JOIN public.messenger_messages m ON m.id::text=i.prompt_message_id
                 WHERE w.messenger_message_id=$1 AND w.status='PLAN' AND w.paused AND w.lease_token IS NULL
                   AND w.execution_result IS NULL AND i.status='PENDING' AND i.free_text AND m.direction='outbound'",
            )
            .bind(input)
            .fetch_optional(pool)
            .await
            .unwrap();
            if let Some(row) = question {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a durable question before execution")
}

async fn reply_twice(
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    reply: &Value,
) {
    let (status, sent) = send(client, endpoint, sender, reply).await;
    assert_eq!(status, StatusCode::CREATED, "{sent}");
    let (status, replay) = send(client, endpoint, sender, reply).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(sent["id"].is_string());
    assert_eq!(sent["id"], replay["id"]);
}

async fn save_draft(
    client: &reqwest::Client,
    url: &str,
    sender: &str,
    revision: i32,
    reply: &mut Value,
) -> Value {
    let saved = client
        .put(url)
        .bearer_auth(sender)
        .json(&json!({
            "expected_revision": revision,
            "mutation_key": Uuid::new_v4(),
            "content": {"client_message_id":reply["client_message_id"], "text":reply["text"]},
        }))
        .send().await.unwrap()
        .error_for_status().unwrap()
        .json::<Value>().await.unwrap();
    reply["draft_revision"] = saved["revision"].clone();
    reply["draft_file_keys"] = json!([]);
    reply["reply_to_message_id"] = Value::Null;
    saved
}

async fn read_draft(client: &reqwest::Client, url: &str, sender: &str) -> Value {
    client.get(url).bearer_auth(sender)
        .send().await.unwrap()
        .error_for_status().unwrap()
        .json().await.unwrap()
}

async fn question_conflict(
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    reply: &Value,
) {
    let (status, error) = send(client, endpoint, sender, reply).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert!(
        error["detail"].as_str().is_some_and(|s| s.contains("question")),
        "the conflict must identify the question, not a busy room or a reused message ID: {error}"
    );
}

pub(super) async fn exercise(
    pool: &PgPool,
    source: &Source,
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    outsider: &str,
    fixture: &DispatcherFixture,
    key: &str,
) {
    let before = fixture.calls.lock().unwrap().len();
    let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("@work @exec {DEMAND}"),
        "text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, endpoint, sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    let draft_url = format!("{}/draft", endpoint.strip_suffix("/messages").unwrap());
    let mut previous: Option<(Uuid, String, Value)> = None;
    for (number, answer) in [FIRST_ANSWER, FINAL_ANSWER].into_iter().enumerate() {
        fixture.release.add_permits(1);
        let (prompt, count, amount) = pending(pool, input).await;
        assert_eq!(count, number as i32 + 1);
        let questions: Value = sqlx::query_scalar(
            "SELECT data->'clarification_questions' FROM public.work WHERE messenger_message_id=$1",
        ).bind(input).fetch_one(pool).await.unwrap();
        let expected = ["Which wing should I cover?", "Which exhibit should I summarize?"];
        assert_eq!(questions, json!([expected[number]]), "only new questions may be asked");
        let message: String = sqlx::query_scalar("SELECT text FROM messenger_messages WHERE id=$1")
            .bind(prompt).fetch_one(pool).await.unwrap();
        assert_eq!(message, expected[number], "deliver only the model's new question");
        assert!(close_cost(amount, 0.013 * (number + 2) as f64));
        assert_eq!(fixture.calls.lock().unwrap().len(), before + number + 2);
        let reminder =
            Box::pin(crate::app::messenger::process_choices::reminders::tests::planner(pool, prompt)).await;
        let mut reply = json!({"client_message_id":Uuid::new_v4(),"text":answer,
            "text_format":"composer","expected_deep":false,"language":"en"});
        if number == 0 {
            reply["reply_to_message_id"] = json!(reminder);
        }
        assert_eq!(
            send(client, endpoint, outsider, &reply).await.0,
            StatusCode::FORBIDDEN
        );
        let reference: String = sqlx::query_scalar(
            "SELECT reference FROM messenger_interactions WHERE prompt_message_id=$1",
        )
        .bind(prompt.to_string())
        .fetch_one(pool)
        .await
        .unwrap();
        if let Some((stale, old_reference, old_reply)) = previous {
            // A retry after the next question appeared returns the original receipt.
            reply_twice(client, endpoint, sender, &old_reply).await;
            let mut old = reply.clone();
            old["reply_to_message_id"] = json!(stale);
            question_conflict(client, endpoint, sender, &old).await;
            old["reply_to_message_id"] = Value::Null;
            old["text"] = json!(format!("#{old_reference} {answer}"));
            question_conflict(client, endpoint, sender, &old).await;
            old["reply_to_message_id"] = json!(prompt);
            question_conflict(client, endpoint, sender, &old).await;
            // The composer persists a plain reply without a selected anchor.
            // None of the rejected attempts consumes the new client ID.
            save_draft(client, &draft_url, sender, 0, &mut reply).await;
        }
        reply_twice(client, endpoint, sender, &reply).await;
        if number == 1 {
            let cleared = read_draft(client, &draft_url, sender).await;
            assert!(cleared["content"].is_null());
            assert_eq!(cleared["revision"], 2, "one draft consumed exactly once");
        }
        previous = Some((reminder, reference, reply));
    }
    fixture.release.add_permits(1);
    let result = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if let Some(settled) = completed(pool, input).await {
                break settled;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("one terminal notification after the last answer");
    assert_eq!(result.status, "SUCCESS");
    assert_eq!(result.dispatch["decision"]["organization"], "tracked");
    assert_eq!(result.forced_route.as_deref(), Some("EXEC"));
    assert_eq!(result.dispatch["allowed_routes"], json!(["EXEC"]));
    assert_eq!(result.attempt_count, 4);
    assert_eq!(result.notified_attempt, 4);
    // Only the agent owner can inspect calls for this Work.
    let manager: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
        .bind(source.agent)
        .fetch_one(pool)
        .await
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("work-manager-{}", source.room.simple()))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(manager)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('WORK_EDIT','LLM_CALL_ACCESS')")
    .bind(role).execute(pool).await.unwrap();
    let owner = token(manager, role, "manager", source.room, key);
    let base = endpoint.split_once("/api/chat/").unwrap().0;
    let calls = client.get(format!("{base}/api/llm-calls?work_id={}", result.work))
        .bearer_auth(&owner).send().await.unwrap().error_for_status().unwrap()
        .json::<Vec<Value>>().await.unwrap();
    let dispatches: Vec<_> = calls.iter().filter(|c| c["purpose"] == "agent.dispatch").collect();
    assert_eq!(dispatches.len(), 3);
    for (index, call) in dispatches.iter().enumerate() {
        assert_eq!(call["work_id"], json!(result.work));
        assert_eq!(call["status"], "completed");
        let prompt = call["prompt"].as_str().unwrap();
        assert_eq!(prompt.contains(FIRST_ANSWER), index >= 1);
        assert_eq!(prompt.contains(FINAL_ANSWER), index == 2);
        if index > 0 {
            assert_ne!(dispatches[index - 1]["work_attempt_id"], call["work_attempt_id"]);
        }
    }
    let scope: Value =
        sqlx::query_scalar("SELECT data->'execution_scope' FROM public.work WHERE id=$1")
            .bind(result.work)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(scope["revision"], 3);
    assert_eq!(scope["requirements"][1]["instruction"], FIRST_ANSWER);
    assert_eq!(scope["requirements"][2]["instruction"], FINAL_ANSWER);
    assert_eq!(scope["grants"], json!([]));
    assert!(close_cost(result.cost, 0.065));
    assert_eq!(result.execution.unwrap()["result"], ANSWER);
    assert_eq!(
        &fixture.calls.lock().unwrap()[before..],
        &[
            Phase::Prepare,
            Phase::Dispatch,
            Phase::Dispatch,
            Phase::Dispatch,
            Phase::Execute
        ]
    );
    // Two independent Works may ask for input in the same room. A new
    // directive opens the second Work. A plain answer must not choose one.
    let before_wait = fixture.calls.lock().unwrap().len();
    let mut waiting = Vec::new();
    for _ in 0..2 {
        let mut next = request.clone();
        next["client_message_id"] = json!(Uuid::new_v4());
        let (status, receipt) = send(client, endpoint, sender, &next).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        fixture.release.add_permits(1);
        let (anchor, _, _) = pending(pool, input).await;
        let (work, revision): (Uuid, i32) = sqlx::query_as(
            "SELECT id, revision FROM work WHERE messenger_message_id=$1",
        )
        .bind(input)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting.is_empty() {
            // Reply to a different message, then continue that conversation
            // without an anchor. Neither line is an answer to the Work.
            for target in [Some(input), None] {
                let unrelated = json!({"client_message_id":Uuid::new_v4(), "text":OTHER_TOPIC,
                    "reply_to_message_id":target,"text_format":"composer","expected_deep":false,"language":"en"});
                let (status, receipt) = send(client, endpoint, sender, &unrelated).await;
                assert_eq!(status, StatusCode::CREATED, "{receipt}");
                delivered_without_new_work(pool, serde_json::from_value(receipt["id"].clone()).unwrap()).await;
            }
            assert_eq!(pending(pool, input).await.0, anchor);
        }
        waiting.push((input, anchor, work, revision));
    }
    let mut ambiguous = json!({"client_message_id":Uuid::new_v4(),"text":FINAL_ANSWER,
        "text_format":"composer","expected_deep":false,"language":"en"});
    let saved = save_draft(client, &draft_url, sender, 2, &mut ambiguous).await;
    question_conflict(client, endpoint, sender, &ambiguous).await;
    let retained = read_draft(client, &draft_url, sender).await;
    assert_eq!(retained, saved, "ambiguous send preserves the draft");
    // Expiration and cancellation close the same attempt. An obsolete
    // anchor must never resume the other Work or start a new conversation.
    for (cancel, (expired, anchor, work, revision)) in [true, false].into_iter().zip(waiting) {
        if cancel {
            let base = endpoint.split_once("/chat/").unwrap().0;
            let stop = || {
                client
                    .post(format!("{base}/work/{work}/cancel"))
                    .json(&json!({"expected_revision":revision}))
            };
            assert_eq!(
                stop().bearer_auth(sender).send().await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
            let stopped = stop()
                .bearer_auth(&owner)
                .send()
                .await
                .unwrap();
            assert_eq!(
                stopped.status(),
                StatusCode::OK,
                "{}",
                stopped.text().await.unwrap()
            );
        } else {
            let changed = sqlx::query(
                "UPDATE messenger_interactions SET expires_at=clock_timestamp()-interval '1 second'
                 WHERE prompt_message_id=$1 AND status='PENDING'",
            )
            .bind(anchor.to_string())
            .execute(pool)
            .await
            .unwrap();
            assert_eq!(changed.rows_affected(), 1);
        }
        let late = json!({"client_message_id":Uuid::new_v4(),"text":FINAL_ANSWER,"reply_to_message_id":anchor,
        "text_format":"composer","expected_deep":false,"language":"en"});
        question_conflict(client, endpoint, sender, &late).await;
        let reference: String = sqlx::query_scalar(
            "SELECT reference FROM messenger_interactions WHERE prompt_message_id=$1",
        )
        .bind(anchor.to_string())
        .fetch_one(pool)
        .await
        .unwrap();
        let mut late_reference = late;
        late_reference["reply_to_message_id"] = Value::Null;
        late_reference["text"] = json!(format!("#{reference} {FINAL_ANSWER}"));
        question_conflict(client, endpoint, sender, &late_reference).await;
        if cancel {
            let closed:bool=sqlx::query_scalar("SELECT w.status='ERROR' AND w.attempt_count=1 AND NOT w.paused
             AND l.notification_state='SKIPPED' AND i.status='CANCELLED' AND i.resolved_at IS NOT NULL
             FROM work w JOIN conversation_work_links l ON l.work_id=w.id
             JOIN messenger_interactions i ON i.metadata->'work_id'=to_jsonb(w.id)
             WHERE w.id=$1 AND i.prompt_message_id=$2").bind(work).bind(anchor.to_string()).fetch_one(pool).await.unwrap();
            assert!(closed);
        } else {
            let timeout = tokio::time::timeout(Duration::from_secs(18), async {
                loop {
                    if let Some(settled) = completed(pool, expired).await {
                        break settled;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("terminal notification after timeout");
            assert_eq!(timeout.status, "ERROR");
            assert_eq!(timeout.attempt_count, 1);
            assert_eq!(timeout.execution.unwrap()["metadata"]["stage"], "dispatch");
        }
    }
    assert_eq!(
        &fixture.calls.lock().unwrap()[before_wait..],
        &[Phase::Prepare, Phase::Dispatch, Phase::Chat, Phase::Chat, Phase::Prepare, Phase::Dispatch]
    );
    for (answer, revoke) in [(true, false), (false, false), (false, true)] {
        let before = fixture.calls.lock().unwrap().len();
        let control = if answer { "@work @high" } else { "@work" };
        let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("{control} {PLANNED_DEMAND} {DETAIL}"),
            "text_format":"composer","expected_deep":false,"language":"en"});
        let (status, receipt) = send(client, endpoint, sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        fixture.release.add_permits(1);
        let (id, reference): (Uuid, String) = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(row) = sqlx::query_as(
                    "SELECT i.id,i.reference FROM public.messenger_interactions i
                     JOIN public.work w ON w.data->'native_clarification'=to_jsonb(i.id)
                     WHERE w.messenger_message_id=$1 AND w.status='PLAN' AND w.paused
                      AND w.attempt_count=2 AND i.status='PENDING' AND w.plan IS NULL",
                )
                .bind(input)
                .fetch_optional(pool)
                .await
                .unwrap()
                {
                    break row;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("one durable question from the planner");
        let previous_high: Option<i32> = if revoke {
            let high = sqlx::query_scalar(
                "SELECT p.text_high_llm_id FROM public.llm_profiles p
                JOIN public.agents a ON a.profile_id=p.id WHERE a.id=$1",
            )
            .bind(source.agent)
            .fetch_one(pool)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE public.llm_profiles p SET text_high_llm_id=NULL
                FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id",
            )
            .bind(source.agent)
            .execute(pool)
            .await
            .unwrap();
            Some(high)
        } else {
            None
        };
        if answer {
            let mut reply = json!({"client_message_id":Uuid::new_v4(),"text":format!("#{reference}"),
                "text_format":"composer","expected_deep":false,"language":"en"});
            question_conflict(client, endpoint, sender, &reply).await;
            reply["text"] = json!(format!("#{reference} {PLAN_ANSWER}"));
            let (status, sent) = send(client, endpoint, sender, &reply).await;
            assert_eq!(status, StatusCode::CREATED, "{sent}");
        } else {
            sqlx::query("UPDATE public.messenger_interactions SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
                .bind(id).execute(pool).await.unwrap();
        }
        let result = tokio::time::timeout(Duration::from_secs(35), async {
            loop {
                if let Some(settled) = completed(pool, input).await {
                    break settled;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        if let Some(high) = previous_high {
            sqlx::query(
                "UPDATE public.llm_profiles p SET text_high_llm_id=$2
                FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id",
            )
            .bind(source.agent)
            .bind(high)
            .execute(pool)
            .await
            .unwrap();
            let result = result.expect("revoked planner closes expired question");
            assert_eq!(result.status, "ERROR");
            assert_eq!(result.attempt_count, 2);
            assert_eq!(
                result.execution.unwrap()["metadata"]["stage"],
                "planner_resume"
            );
            assert_eq!(
                &fixture.calls.lock().unwrap()[before..],
                &[Phase::Prepare, Phase::Dispatch, Phase::Plan]
            );
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT i.status='EXPIRED' AND i.resolved_at IS NOT NULL AND NOT w.paused
                    AND w.plan IS NULL AND a.status='SUCCESS'
                 FROM public.work w JOIN public.work_attempts a ON w.id=a.work_id
                 JOIN public.messenger_interactions i ON a.data->'native_planner_question'=to_jsonb(i.id)
                 WHERE w.id=$1 AND a.attempt_number=2 AND i.id=$2")
                .bind(result.work).bind(id).fetch_one(pool).await.unwrap());
            continue;
        }
        let result = result.expect("replanning without a second dispatch");
        assert_eq!(result.status, "SUCCESS");
        assert_eq!(result.attempt_count, 4);
        assert_eq!(result.forced_effort.as_deref(), answer.then_some("high"));
        assert!(close_cost(result.cost, 0.076));
        assert_eq!(result.execution.unwrap()["result"], SYNTHESIS);
        assert_eq!(
            &fixture.calls.lock().unwrap()[before..],
            &[
                Phase::Prepare,
                Phase::Dispatch,
                Phase::Plan,
                Phase::Plan,
                Phase::Leaf,
                Phase::Synthesize
            ]
        );
    }
}
pub(super) const DETAIL: &str = "Clarify the coastline.";
pub(super) const PLAN_ANSWER: &str = "Use the synthetic eastern coastline.";
