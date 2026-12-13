use super::*;

pub(super) const DEMAND: &str = "Summarize the selected synthetic exhibit.";
pub(super) const FIRST_ANSWER: &str = "Restrict the scope to the northern wing.";
pub(super) const FINAL_ANSWER: &str = "Use the synthetic pottery exhibit.";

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
    let mut previous = None;
    for (number, answer) in [FIRST_ANSWER, FINAL_ANSWER].into_iter().enumerate() {
        fixture.release.add_permits(1);
        let (prompt,count,amount):(Uuid,i32,f64)=tokio::time::timeout(Duration::from_secs(22),async {
            loop {
                let pending=sqlx::query_as("SELECT m.id,w.attempt_count,w.cost FROM public.work w
                    JOIN public.messenger_interactions i ON w.data->'native_clarification'=to_jsonb(i.id)
                    JOIN public.messenger_messages m ON m.id::text=i.prompt_message_id
                    WHERE w.messenger_message_id=$1 AND w.status='PLAN' AND w.paused AND w.lease_token IS NULL
                    AND w.execution_result IS NULL AND i.status='PENDING' AND i.free_text AND m.direction='outbound'")
                    .bind(input).fetch_optional(pool).await.unwrap();
                if let Some(row)=pending{break row}
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.expect("a durable question before execution");
        assert_eq!(count, number as i32 + 1);
        assert!(close_cost(amount, 0.013 * (number + 2) as f64));
        assert_eq!(fixture.calls.lock().unwrap().len(), before + number + 2);
        let prompt = if number == 0 {
            Box::pin(crate::app::messenger::process_choices::reminders::tests::planner(pool, prompt)).await
        } else {
            prompt
        };
        let reply = json!({"client_message_id":Uuid::new_v4(),"text":answer,"reply_to_message_id":prompt,
            "text_format":"composer","expected_deep":false,"language":"en"});
        assert_eq!(
            send(client, endpoint, outsider, &reply).await.0,
            StatusCode::FORBIDDEN
        );
        if let Some(stale) = previous {
            let mut old = reply.clone();
            old["reply_to_message_id"] = json!(stale);
            assert!(!send(client, endpoint, sender, &old).await.0.is_success());
        }
        let (status, sent) = send(client, endpoint, sender, &reply).await;
        assert_eq!(status, StatusCode::CREATED, "{sent}");
        let (status, replay) = send(client, endpoint, sender, &reply).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(sent["id"], replay["id"]);
        previous = Some(prompt);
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
    // Expiration closes the same attempt, preserves its receipt, and cannot
    // authorize a later execution or turn the stale reply into ordinary chat.
    for cancel in [false, true] {
        let before_wait = fixture.calls.lock().unwrap().len();
        let mut expired = request.clone();
        expired["client_message_id"] = json!(Uuid::new_v4());
        let (status, receipt) = send(client, endpoint, sender, &expired).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let expired: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        fixture.release.add_permits(1);
        let (anchor,work,revision):(Uuid,Uuid,i32)=tokio::time::timeout(Duration::from_secs(22),async{
        loop{
            if let Some(id)=sqlx::query_as(
                "UPDATE public.messenger_interactions i SET expires_at=CASE WHEN $3 THEN expires_at ELSE clock_timestamp()-interval '1 second' END
                 FROM public.work w WHERE w.messenger_message_id=$1 AND w.status='PLAN' AND w.paused
                  AND i.room_id=$2 AND i.status='PENDING' AND w.data->'native_clarification'=to_jsonb(i.id)
                 RETURNING i.prompt_message_id::uuid,w.id,w.revision")
                .bind(expired).bind(source.room.to_string()).bind(cancel).fetch_optional(pool).await.unwrap(){break id}
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("a new wait, independent of the completed one");
        if cancel {
            let manager: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
                .bind(source.agent)
                .fetch_one(pool)
                .await
                .unwrap();
            let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
                .bind(format!("cancel-{}", source.room.simple()))
                .fetch_one(pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
                .bind(manager)
                .bind(role)
                .execute(pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='WORK_EDIT'")
            .bind(role).execute(pool).await.unwrap();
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
                .bearer_auth(token(manager, role, "manager", source.room, key))
                .send()
                .await
                .unwrap();
            assert_eq!(
                stopped.status(),
                StatusCode::OK,
                "{}",
                stopped.text().await.unwrap()
            );
        }
        let late = json!({"client_message_id":Uuid::new_v4(),"text":FINAL_ANSWER,"reply_to_message_id":anchor,
        "text_format":"composer","expected_deep":false,"language":"en"});
        assert_eq!(
            send(client, endpoint, sender, &late).await.0,
            StatusCode::CONFLICT
        );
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
        assert_eq!(
            &fixture.calls.lock().unwrap()[before_wait..],
            &[Phase::Prepare, Phase::Dispatch]
        );
    }
    for (answer, revoke) in [(true, false), (false, false), (false, true)] {
        let before = fixture.calls.lock().unwrap().len();
        let control = if answer { "@work @high" } else { "@work" };
        let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("{control} {PLANNED_DEMAND} {DETAIL}"),
            "text_format":"composer","expected_deep":false,"language":"en"});
        let (status, receipt) = send(client, endpoint, sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        fixture.release.add_permits(1);
        let (id, anchor): (Uuid, Uuid) = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(row) = sqlx::query_as(
                    "SELECT i.id,i.prompt_message_id::uuid FROM public.messenger_interactions i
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
            let reply = json!({"client_message_id":Uuid::new_v4(),"text":PLAN_ANSWER,"reply_to_message_id":anchor,
                "text_format":"composer","expected_deep":false,"language":"en"});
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
