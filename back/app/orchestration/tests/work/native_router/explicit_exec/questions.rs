use super::*;
#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_ask_question_reopens_claude_after_worker_restart() {
    Box::pin(explicit_journey(Journey::ClaudeQuestion)).await;
}

pub(super) async fn claude(Json(request): Json<Value>) -> axum::response::Response {
    use crate::app::inference::embedded_anthropic::fixture;
    let document = request["messages"]
        .to_string()
        .contains("Ask for a document");
    let last = request["messages"].as_array().unwrap().last().unwrap();
    if let Some(result) = last["content"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|b| b["type"] == "tool_result"))
    {
        assert!(
            result
                .to_string()
                .contains(if document { "chat://" } else { "blue" })
        );
        return fixture::answer(STANDARD, 2, ANSWER_BODY);
    }
    let args = if document {
        json!({"question":"Please attach the document","type":"attachment"})
    } else {
        json!({"question":"Which color?","type":"choice","options":["blue","red"]})
    };
    fixture::propose(STANDARD, 1, "mcp__galaris__ask_question", args)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and local HTTP"]
async fn postgres_work_ask_question_resumes_with_the_authenticated_answer() {
    Box::pin(explicit_journey(Journey::Question)).await;
}

pub(super) async fn serve(Json(request): Json<Value>) -> impl IntoResponse {
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let continued = last["role"] == "tool";
    let messages = request["messages"].to_string();
    let delta = if continued {
        let answer = last.to_string();
        if messages.contains("Ask for the cover") {
            assert!(
                ["blue", "red", "ocean"]
                    .iter()
                    .any(|value| answer.contains(value))
            );
        } else if messages.contains("Ask for the background") {
            assert!(answer.contains("red"));
        } else if messages.contains("Ask for the city") {
            assert!(answer.contains("Lisbon"));
        } else if messages.contains("Ask for a document") {
            assert!(answer.contains("chat://"));
        } else {
            assert!(answer.contains("blue"));
        }
        json!({"role":"assistant","content":ANSWER_BODY})
    } else {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "ask_question")
        );
        let args = if messages.contains("Ask for the cover") {
            json!({"question":"Which cover?","type":"choice","options":["blue","red"]})
        } else if messages.contains("Ask for the city") {
            json!({"question":"Which city?","type":"text"})
        } else if messages.contains("Ask for a document") {
            json!({"question":"Please attach the document","type":"attachment"})
        } else {
            json!({"question":"Which color?","type":"choice","options":["blue","red"]})
        };
        json!({"role":"assistant","tool_calls":[{"index":0,"id":"question","type":"function",
            "function":{"name":"ask_question","arguments":args.to_string()}}]})
    };
    let chunk = json!({"id":"question","object":"chat.completion.chunk","created":1,"model":request["model"],
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"question","object":"chat.completion.chunk","created":1,"model":request["model"],
        "choices":[{"index":0,"delta":{},"finish_reason":if continued{"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

pub(super) async fn decide(Json(input): Json<Value>) -> Json<Value> {
    let criteria = input["questions"]["reply"]["criteria"].as_object().unwrap();
    let message = input["state"].as_str().unwrap();
    assert!(
        criteria
            .values()
            .any(|value| value.as_str().unwrap().contains("blue"))
    );
    if message.contains("cover") {
        for topic in ["Which color?", "Which cover?"] {
            for color in ["blue", "red"] {
                assert!(criteria.values().any(|value| {
                    let criterion = value.as_str().unwrap();
                    criterion.contains(topic) && criterion.contains(color)
                }));
            }
        }
    }
    let selected = if message.contains("ocean") {
        let topic = if message.contains("cover") {
            "Which cover?"
        } else {
            "Which color?"
        };
        criteria
            .iter()
            .find(|(_, value)| {
                value
                    .as_str()
                    .is_some_and(|s| s.contains(topic) && s.contains("blue"))
            })
            .expect("Expected the requested question and option in the decision")
            .0
            .as_str()
    } else {
        "none"
    };
    Json(json!({"model":"fixture-decision","id":"fixture",
        "answers":{"reply":{"choice":selected}},"usage":{"input_tokens":8,"output_tokens":2}}))
}

pub(super) async fn journey<T>(
    state: &AppState,
    actor: &crate::core::user::Actor,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    editor: i32,
    token: &str,
    provider: i32,
    scenario: Journey,
    other_token: &str,
    restart: impl std::future::Future<Output = T>,
) -> T {
    use crate::app::messenger::questions::{Routing, classify};
    let pool = &state.pool;
    sqlx::query(r#"WITH p AS (
        INSERT INTO llm_providers(name,provider_type,base_url,api_key)
        SELECT gen_random_uuid()::text,'decision',base_url,'synthetic-decision-key'
        FROM llm_providers WHERE id=$1 RETURNING id
    ), m AS (
        INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
        SELECT id,gen_random_uuid()::text,'fixture-decision','Synthetic decision','decision','["decision"]' FROM p RETURNING id
    ) UPDATE llm_profiles SET decision_llm_id=m.id FROM m WHERE llm_profiles.id=(SELECT profile_id FROM agents WHERE id=$2)"#)
        .bind(provider).bind(agent).execute(pool).await.unwrap();
    sqlx::query("UPDATE llm_providers SET api_key='synthetic-key',provider_type='openai_compatible' WHERE id=$1")
        .bind(provider).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
        WHERE code IN ('CHAT_SEND','CHAT_ACCESS','WORK_ACCESS','FILE_ACCESS') ON CONFLICT DO NOTHING",
    )
    .bind(editor)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('chat','Chat','','{}')
        ON CONFLICT(code) DO NOTHING").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='chat'")
        .bind(agent).execute(pool).await.unwrap();
    if let Journey::ParallelQuestions(case) = scenario {
        return Box::pin(parallel_questions::exercise(
            case,
            state,
            actor,
            client,
            base,
            agent,
            token,
            other_token,
            restart,
        ))
        .await;
    }
    let historical = (!scenario.uses_claude()).then_some(pool);
    let work =
        process_wait::start_work(historical, client, base, agent, token, "Ask for a color").await;
    let (room,prompt):(String,String)=tokio::time::timeout(Duration::from_secs(30),async {
        loop {
            let (status,error):(String,Option<String>)=sqlx::query_as("SELECT status::text,last_error FROM work WHERE id=$1")
                .bind(work).fetch_one(pool).await.unwrap();
            assert_ne!(status,"ERROR","{error:?}");
            if let Some(row)=sqlx::query_as("SELECT room_id,prompt_message_id FROM messenger_interactions
                WHERE kind='question' AND metadata->'work_id'=to_jsonb($1::uuid) AND status='PENDING'")
                .bind(work).fetch_optional(pool).await.unwrap(){return row}
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("Question published");
    // Exercise the button and cancellation paths in isolated transactions
    // before delivering the real text reply to the waiting worker.
    use crate::app::messenger::{interaction_answer, native_input, questions};
    let id: Uuid =
        sqlx::query_scalar("SELECT id FROM messenger_interactions WHERE prompt_message_id=$1")
            .bind(&prompt)
            .fetch_one(pool)
            .await
            .unwrap();
    let parked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM work w JOIN work_attempts a
        ON a.work_id=w.id AND a.attempt_number=w.attempt_count JOIN llm_inferences i
        ON a.data#>'{native_text,inference_id}'=to_jsonb(i.id)
        JOIN llm_inference_attempts ia ON ia.inference_id=i.id AND ia.number=i.generation
        WHERE w.id=$1 AND w.lease_token IS NULL AND w.data->'parked_question'=to_jsonb($2::uuid)
        AND i.status='queued' AND i.authority->'parked_tool'=to_jsonb($2::uuid) AND ia.lease_token IS NULL)")
        .bind(work).bind(id).fetch_one(pool).await.unwrap();
    assert!(parked);
    let restarted = restart.await;
    for cancelled in [false, true] {
        let mut tx = pool.begin().await.unwrap();
        let target = native_input::lock_target(&mut tx, room.parse().unwrap(), actor.user.id)
            .await
            .unwrap()
            .unwrap();
        if cancelled {
            questions::CANCEL
                .emit((&mut tx, work))
                .await
                .unwrap()
                .unwrap();
        }
        let click = Box::pin(interaction_answer::capture(
            &mut tx,
            state.encryption.as_deref(),
            actor,
            &target,
            id,
            "1",
            None,
        ))
        .await;
        assert_eq!(click.is_ok(), !cancelled);
        let saved: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM work_attempts WHERE work_id=$1
            AND data#>>'{question_answer,option_id}'='1')",
        )
        .bind(work)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(saved, !cancelled);
        tx.rollback().await.unwrap();
    }
    for (incoming, select) in [
        ("What time is it?", false),
        ("The color of the ocean", true),
    ] {
        let routing = Box::pin(classify(
            state,
            actor,
            room.parse().unwrap(),
            Uuid::new_v4(),
            None,
            incoming,
            false,
        ))
        .await
        .unwrap();
        match routing {
            Routing::Independent if !select => (),
            Routing::Selected(_, Some(option)) if select => assert_eq!(option, "1"),
            _ => panic!("Incorrect pending question routing for {incoming}"),
        }
    }
    let url = format!(
        "{}/api/chat/rooms/{room}/messages",
        base.trim_end_matches("/api/work")
    );
    let body =
        json!({"client_message_id":Uuid::new_v4(),"reply_to_message_id":prompt,"text":"blue"});
    for _ in 0..2 {
        response(
            client.post(&url).bearer_auth(token).json(&body),
            StatusCode::CREATED,
        )
        .await;
    }
    process_wait::finished(pool, work).await;
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM messenger_interactions WHERE kind='question'
        AND metadata->'work_id'=to_jsonb($1::uuid) AND status='RESOLVED' AND resolution->>'option_id'='1'")
        .bind(work).fetch_one(pool).await.unwrap();
    assert_eq!(count, 1);
    let document =
        process_wait::start_work(historical, client, base, agent, token, "Ask for a document")
            .await;
    let destination:String=tokio::time::timeout(Duration::from_secs(30),async {
        loop {
            if let Some(room)=sqlx::query_scalar("SELECT room_id FROM messenger_interactions
                WHERE kind='question' AND metadata->'work_id'=to_jsonb($1::uuid) AND status='PENDING'
                AND metadata->>'answer_type'='attachment'")
                .bind(document).fetch_optional(pool).await.unwrap(){return room}
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("Attachment requested");
    use reqwest::multipart::{Form, Part};
    let form = Form::new()
        .text("client_message_id", Uuid::new_v4().to_string())
        .part(
            "files",
            Part::bytes(b"synthetic document".to_vec()).file_name("example.txt"),
        );
    let endpoint = format!(
        "{}/api/chat/rooms/{destination}/attachments",
        base.trim_end_matches("/api/work")
    );
    response(
        client.post(endpoint).bearer_auth(token).multipart(form),
        StatusCode::CREATED,
    )
    .await;
    process_wait::finished(pool, document).await;
    let attachments: Value = sqlx::query_scalar(
        "SELECT resolution#>'{answer,attachments}' FROM messenger_interactions
        WHERE kind='question' AND metadata->'work_id'=to_jsonb($1::uuid) AND status='RESOLVED'",
    )
    .bind(document)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(attachments.as_array().unwrap().len(), 1);
    assert!(attachments[0].as_str().unwrap().starts_with("chat://"));
    restarted
}
