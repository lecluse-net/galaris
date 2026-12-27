use super::*;
use sha2::{Digest, Sha256};

async fn checked(request: reqwest::RequestBuilder, status: StatusCode) -> String {
    let response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .unwrap();
    let actual = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(actual, status, "{body}");
    body
}

pub(super) async fn verify(
    pool: &PgPool,
    base: &str,
    owner: i32,
    agent: i32,
    reader: &str,
    stranger: &str,
    encryption: &Encryption,
) {
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let base = base.strip_suffix("/work").unwrap();
    let code: String = sqlx::query_scalar("SELECT code FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_agent_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic Chat API','synthetic',$2,true)",
    )
    .bind(owner)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    let models = format!("{base}/agent/openai/models");
    checked(
        client.get(&models).bearer_auth(reader),
        StatusCode::FORBIDDEN,
    )
    .await;
    let allowed = checked(client.get(&models).bearer_auth(&token), StatusCode::OK).await;
    assert!(allowed.contains(&code));
    let hidden = checked(client.get(&models).bearer_auth(stranger), StatusCode::OK).await;
    assert!(!hidden.contains(&code));
    let aliases = checked(
        client
            .get(format!("{base}/janus/openai/models"))
            .bearer_auth(&token),
        StatusCode::OK,
    )
    .await;
    assert!(aliases.contains("janus"));
    let target = format!("{base}/agent/openai/chat/completions");
    let text = "@standard Synthetic API <literal>";
    let conversation = Uuid::new_v4().to_string();
    let run = process(pool, agent).await;
    let marker = format!(
        "galaris_process_context:{}",
        json!({"process_run_id":run,"correlation_id":"api-call"})
    );
    // The agent profile owns sampling. Unused compatibility options must
    // neither reject the request nor bypass the authorization below.
    let body = json!({"model":code,"conversation_id":conversation,
        "temperature":3.25,"top_p":1.1,"frequency_penalty":2.5,"presence_penalty":-2.5,"messages":[
        {"role":"system","content":marker},
        {"role":"assistant","content":"Synthetic history @plan"},
        {"role":"user","content":text}]});
    checked(
        client.post(&target).bearer_auth(stranger).json(&body),
        StatusCode::BAD_GATEWAY,
    )
    .await;
    let mut unverified = body.clone();
    unverified["galaris_process_run_id"] = json!(Uuid::new_v4());
    checked(
        client.post(&target).bearer_auth(&token).json(&unverified),
        StatusCode::FORBIDDEN,
    )
    .await;
    let reply: Value = serde_json::from_str(
        &checked(
            client.post(&target).bearer_auth(&token).json(&body),
            StatusCode::OK,
        )
        .await,
    )
    .unwrap();
    assert_eq!(
        reply["choices"][0]["message"]["content"], "Synthetic Work answer",
        "{reply}"
    );
    assert_eq!(reply["model"], code);
    assert_eq!(reply["conversation_id"], conversation);
    let events: Vec<Value> = sqlx::query_scalar(
        "SELECT e.payload FROM public.process_run_events e
        JOIN public.work w ON w.data->>'process_run_id'=e.run_id::text AND w.agent_id=$2
        WHERE e.run_id=$1 AND e.source='agent' AND e.event_type='agent.called'",
    )
    .bind(run)
    .bind(agent)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        events,
        vec![json!({"target_code":code,"correlation_id":"api-call"})]
    );
    let remote = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", remote.local_addr().unwrap());
    let process_api = Router::new().route(
        "/api/v1/executions/{execution}",
        axum::routing::get(
            move |axum::extract::Path(execution): axum::extract::Path<String>,
                  headers: HeaderMap,
                  axum::extract::Query(query): axum::extract::Query<Value>| async move {
                assert_eq!(headers["x-n8n-api-key"], "synthetic-engine");
                assert_eq!(query["includeData"], "false");
                let workflow = if execution == run.to_string() {
                    run.to_string()
                } else {
                    "other".to_owned()
                };
                Json(json!({"workflowId":workflow,"id":execution,"status":"running"}))
            },
        ),
    );
    let worker = tokio::spawn(async move { axum::serve(remote, process_api).await.unwrap() });
    let keys = ["PROCESS_N8N_BASE_URL", "PROCESS_N8N_API_TOKEN"];
    let previous = params::stored_values_in(pool, &keys).await.unwrap();
    for (name, value) in keys
        .into_iter()
        .zip([endpoint, encryption.encrypt("synthetic-engine")])
    {
        sqlx::query("INSERT INTO public.params(name,value) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value")
            .bind(name).bind(value).execute(pool).await.unwrap();
    }
    checked(
        client
            .post(&target)
            .bearer_auth(&token)
            .json(&json!({"model":code,
        "galaris_workflow_id":run,"galaris_engine_run_id":"wrong",
        "messages":[{"role":"user","content":text}]})),
        StatusCode::BAD_GATEWAY,
    )
    .await;
    let output = checked(
        client
            .post(format!("{base}/janus/openai/chat/completions"))
            .bearer_auth(&token)
            .json(
                &json!({"model":"janus","conversation_id":conversation,"stream":true,
            "galaris_workflow_id":run,"galaris_engine_run_id":run,
            "messages":[{"role":"user","content":format!("@{code} {text}")}]}),
            ),
        StatusCode::OK,
    )
    .await;
    worker.abort();
    for key in keys {
        if let Some(value) = previous.get(key) {
            sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
                .bind(key)
                .bind(value)
                .execute(pool)
                .await
                .unwrap();
        } else {
            sqlx::query("DELETE FROM public.params WHERE name=$1")
                .bind(key)
                .execute(pool)
                .await
                .unwrap();
        }
    }
    let linked: Vec<String> = sqlx::query_scalar(
        "SELECT r.engine_run_id FROM public.process_runs r
        JOIN public.work w ON w.data->>'process_run_id'=r.id::text
        WHERE w.agent_id=$1 AND r.engine_code='n8n' AND r.id<>$2",
    )
    .bind(agent)
    .bind(run)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(linked, [run.to_string()]);
    let mut frames = output.trim().split("\n\n");
    let mut next = || {
        serde_json::from_str::<Value>(frames.next().unwrap().strip_prefix("data: ").unwrap())
            .unwrap()
    };
    let role = next();
    assert_eq!(role["conversation_id"], conversation);
    assert_eq!(role["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(
        next()["choices"][0]["delta"]["content"],
        "Synthetic Work answer"
    );
    assert_eq!(next()["choices"][0]["finish_reason"], "stop");
    assert_eq!(frames.collect::<Vec<_>>(), ["data: [DONE]"]);
    let control = |auth: &str, content: &str| {
        client
            .post(format!("{base}/janus/openai/chat/completions"))
            .bearer_auth(auth)
            .json(&json!({"model":"janus","conversation_id":conversation,
              "messages":[{"role":"user","content":content}]}))
    };
    checked(control(reader, "/reset"), StatusCode::FORBIDDEN).await;
    let selected = checked(control(&token, &format!("@{code}")), StatusCode::OK).await;
    assert!(selected.contains(&format!("(@{code})")), "{selected}");
    let isolated = checked(control(stranger, "Continue"), StatusCode::OK).await;
    assert!(
        !isolated.contains(&code) && isolated.contains("Janus"),
        "{isolated}"
    );
    for instruction in ["/reset", "Continue"] {
        let guide = checked(control(&token, instruction), StatusCode::OK).await;
        assert!(
            guide.contains("Janus") && guide.contains(&format!("@{code}")),
            "{guide}"
        );
    }
    let rows: Vec<(String, i64, String, String)> = sqlx::query_as(
        "SELECT t.objective,jsonb_array_length(t.messages)::bigint,t.status::text,c.purpose
        FROM public.work t LEFT JOIN public.llm_calls c ON c.work_id=t.id
        WHERE t.agent_id=$1 AND t.requester_user_id=$2 AND t.ai AND t.message_platform='openai'
          AND t.data->>'conversation_id'=$3 ORDER BY jsonb_array_length(t.messages)",
    )
    .bind(agent)
    .bind(owner)
    .bind(format!("human:{owner}:{conversation}"))
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (index, (objective, count, status, purpose)) in rows.into_iter().enumerate() {
        assert_eq!(count, index as i64 + 1);
        assert!(objective.contains("&lt;literal&gt;"));
        assert_eq!(status, "SUCCESS");
        assert_eq!(purpose, "agent.exec");
    }
}

async fn process(pool: &PgPool, agent: i32) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('n8n','Synthetic API','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("WITH service AS (
        SELECT id,code FROM public.services WHERE code='n8n'
    ), sharing AS (
        INSERT INTO public.share_configs(id,resource_kind) VALUES($2,'process') RETURNING id
    ), definition AS (
        INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
        SELECT $3,service.id,$1,'Fixture',sharing.id,'process' FROM service,sharing RETURNING id
    ) INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
         callback_token,status,engine_run_id)
        SELECT $4,definition.id,$3,service.code,$1,'synthetic-callback','running','fixture-'||$1 FROM definition,service")
        .bind(id.to_string()).bind(Uuid::new_v4()).bind(agent).bind(id)
        .execute(pool).await.unwrap();
    id
}
