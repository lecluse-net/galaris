use axum::http::{StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::body;

pub(super) struct Fixture<'a> {
    pub pool: &'a PgPool,
    pub http: &'a reqwest::Client,
    pub base: &'a str,
    pub turn: Uuid,
    pub sibling: Uuid,
    pub room: Uuid,
    pub session: Uuid,
    pub agent: i32,
    pub outsider_id: i32,
    pub owner_token: &'a str,
    pub outsider: &'a str,
    pub manager: &'a str,
    pub denied: &'a str,
}

pub(super) async fn verify(
    Fixture {
        pool,
        http,
        base,
        turn,
        sibling,
        room,
        session,
        agent,
        outsider_id,
        owner_token,
        outsider,
        manager,
        denied,
    }: Fixture<'_>,
) {
    let url = format!("{base}/turns/{turn}/dataset");
    let request = |token: &str| http.get(&url).bearer_auth(token);
    let foreign_agent = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         SELECT $2,title_id,'unrelated-' || $3,'Unrelated','Agent' FROM public.agents WHERE id=$1
         RETURNING id",
    )
    .bind(agent)
    .bind(outsider_id)
    .bind(Uuid::new_v4().simple().to_string())
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET job_title='Synthetic title', personality='Synthetic personality', job_description='Synthetic description' WHERE id=$1")
        .bind(agent).execute(pool).await.unwrap();
    sqlx::query("UPDATE public.conversation_rounds SET encrypted_checkpoint='NEVER_EXPORT_CHECKPOINT' WHERE id=$1")
        .bind(turn).execute(pool).await.unwrap();
    sqlx::query(
        "UPDATE public.voice_sessions SET teardown_error='NEVER_EXPORT_TEARDOWN' WHERE id=$1",
    )
    .bind(session)
    .execute(pool)
    .await
    .unwrap();

    let mut ids = [Uuid::new_v4(), Uuid::new_v4()];
    ids.sort_unstable();
    insert_call(
        pool,
        ids[1],
        turn,
        None,
        None,
        "  Another response  ",
        false,
    )
    .await;
    insert_call(
        pool,
        ids[0],
        turn,
        Some(agent),
        None,
        "  Synthetic response  ",
        false,
    )
    .await;
    insert_call(
        pool,
        Uuid::new_v4(),
        turn,
        Some(agent),
        None,
        "NEVER_EXPORT_DELETED",
        true,
    )
    .await;
    insert_call(
        pool,
        Uuid::new_v4(),
        turn,
        Some(foreign_agent),
        None,
        "NEVER_EXPORT_FOREIGN_AGENT",
        false,
    )
    .await;
    insert_call(
        pool,
        Uuid::new_v4(),
        sibling,
        Some(agent),
        None,
        "NEVER_EXPORT_OTHER_TURN",
        false,
    )
    .await;
    for (private_request, private_authority) in [
        (json!({"private_document_summary": true}), json!({})),
        (json!({}), json!({"source_kind":"goal_tracking"})),
    ] {
        let inference = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        sqlx::query("INSERT INTO public.llm_inferences(id,request,authority,status,generation,event_sequence,created_at)
                     VALUES($1,$2,$3,'completed',1,0,now())")
            .bind(inference).bind(private_request).bind(private_authority).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO public.llm_inference_attempts(id,inference_id,number,status) VALUES($1,$2,1,'completed')")
            .bind(attempt).bind(inference).execute(pool).await.unwrap();
        insert_call(
            pool,
            Uuid::new_v4(),
            turn,
            Some(agent),
            Some(attempt),
            "NEVER_EXPORT_PRIVATE_TRACE",
            false,
        )
        .await;
    }

    body(http.get(&url), StatusCode::UNAUTHORIZED).await;
    body(request(denied), StatusCode::FORBIDDEN).await;
    body(request(outsider), StatusCode::NOT_FOUND).await;
    let missing = format!("{base}/turns/{}/dataset", Uuid::new_v4());
    body(
        http.get(&missing).bearer_auth(owner_token),
        StatusCode::NOT_FOUND,
    )
    .await;
    let expected_turn = body(
        http.get(format!("{base}/turns/{turn}"))
            .bearer_auth(owner_token),
        StatusCode::OK,
    )
    .await;
    let response = request(owner_token).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let raw = response.text().await.unwrap();
    assert!(!raw.contains("NEVER_EXPORT_"));
    let exported: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(exported.as_object().unwrap().len(), 4);
    assert_eq!(exported["turn"], expected_turn);
    assert_eq!(exported["turn"]["llm_call_count"], 2);
    let history = body(
        http.get(format!("{base}/{session}"))
            .bearer_auth(owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(history["turns"][0]["llm_call_count"], 1);
    assert_eq!(history["turns"][1]["llm_call_count"], 2);
    assert_eq!(exported["session"].as_object().unwrap().len(), 8);
    assert_eq!(exported["session"]["id"], json!(session));
    assert_eq!(exported["session"]["messenger_room_id"], json!(room));
    assert_eq!(exported["session"]["status"], "COMPLETED");
    assert_eq!(exported["agent"]["id"], agent);
    assert_eq!(exported["agent"]["job_title"], "Synthetic title");
    assert_eq!(exported["agent"]["personality"], "Synthetic personality");
    assert_eq!(
        exported["agent"]["job_description"],
        "Synthetic description"
    );
    assert_eq!(exported["agent"]["driver"], "internal");
    let rows = exported["llm_calls"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (row, id) in rows.iter().zip(ids) {
        assert_eq!(row["id"], json!(id));
        assert_eq!(row["conversation_round_id"], json!(turn));
        assert_eq!(row["purpose"], "conversation.audio");
        assert_eq!(row["call_type"], "chat");
        assert_eq!(
            row["tool_calls"],
            json!([{"name":"synthetic","arguments":{},"result":"value"}])
        );
        assert!(row.get("user_id").is_none());
    }
    assert_eq!(rows[0]["response_text"], "Synthetic response");
    assert_eq!(rows[0]["reasoning"], "Synthetic reasoning");
    assert_eq!(body(request(manager), StatusCode::OK).await, exported);

    // The existing Python export has no row/byte cap. Even a large replay must
    // retain the tail and form one complete JSON object.
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id, conversation_round_id, agent_id, provider_name, requested_model, effective_model,
            status, stream, request_messages, prompt, system_prompt, response_text, reasoning, tool_calls,
            usage, input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
            reasoning_tokens, started_at, duration, created_at, updated_at
         ) SELECT gen_random_uuid(), $1, $2, 'Synthetic', 'voice-model', 'voice-model', 'completed',
                  false, '[]', '', '', CASE WHEN n=501 THEN repeat('x', 9*1024*1024) || 'tail' ELSE '' END,
                  '', '[]', '{}', 0, 0, 0, 0, 0, 0, '2030-01-03T11:00:11Z'::timestamptz + n * interval '1 second',
                  0, now(), now()
           FROM generate_series(1,501) n",
    ).bind(turn).bind(agent).execute(pool).await.unwrap();
    let large = body(request(owner_token), StatusCode::OK).await;
    let rows = large["llm_calls"].as_array().unwrap();
    assert_eq!(rows.len(), 503);
    assert_eq!(large["turn"]["llm_call_count"], 503);
    let last = rows.last().unwrap()["response_text"].as_str().unwrap();
    assert_eq!(last.len(), 9 * 1024 * 1024 + 4);
    assert!(last.ends_with("tail"));
}

pub(super) async fn insert_call(
    pool: &PgPool,
    id: Uuid,
    turn: Uuid,
    agent: Option<i32>,
    attempt: Option<Uuid>,
    output: &str,
    deleted: bool,
) {
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id, conversation_round_id, agent_id, inference_attempt_id, purpose, provider_name,
            requested_model, effective_model, status, stream, request_messages, prompt, system_prompt,
            response_text, reasoning, tool_calls, usage, input_tokens, output_tokens, total_tokens,
            cache_read_tokens, cache_write_tokens, reasoning_tokens, started_at, duration, created_at,
            updated_at, deleted_at
         ) VALUES ($1,$2,$3,$4,'agent.exec','Synthetic','voice-model','voice-model','completed',
                   false,'[]','Synthetic prompt','Synthetic system',$5,'  Synthetic reasoning   ',
                   '[{\"name\":\"synthetic\",\"arguments\":{},\"result\":\" value \"}]','{}',
                   1,2,3,0,0,0,'2030-01-03T11:00:10Z',1.0,now(),now(),CASE WHEN $6 THEN now() END)",
    ).bind(id).bind(turn).bind(agent).bind(attempt).bind(output).bind(deleted).execute(pool).await.unwrap();
}
