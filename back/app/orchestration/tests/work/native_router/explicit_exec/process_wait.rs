use super::*;

#[tokio::test]
#[ignore = "requires a synchronized disposable Rust integration database"]
async fn postgres_work_http_process_wait_yields_capacity_and_uses_the_same_turn() {
    crate::subscribe_process_events();
    Box::pin(explicit_journey(Journey::ProcessWait)).await
}

const FLOW: &str = "held_process";

pub(super) async fn serve(
    State(pool): State<PgPool>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = &request["model"];
    let continued = request["messages"].as_array().unwrap().last().unwrap()["role"] == "tool";
    let independent = request["messages"]
        .to_string()
        .contains("Independent activity");
    let delta = if continued {
        let linked: bool = sqlx::query_scalar(
            "SELECT count(*)=1 AND bool_and(r.status='success' AND r.await_resolved_at IS NOT NULL)
             FROM process_runs r JOIN process_definitions d ON d.id=r.process_id
             WHERE d.engine_process_id=$1",
        )
        .bind(FLOW)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            linked,
            "the parent resumed before receiving its terminal event"
        );
        json!({"role":"assistant","content":ANSWER_BODY})
    } else if independent {
        json!({"role":"assistant","content":"Independent activity completed."})
    } else {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "process_start")
        );
        let args =
            json!({"workflow_id":FLOW,"wait_for_completion":true,"idempotency_key":"held-once"});
        json!({"role":"assistant","tool_calls":[{"index":0,"id":"launch","type":"function",
            "function":{"name":"process_start","arguments":args.to_string()}}]})
    };
    let chunk = json!({"id":"process","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"process","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":if continued||independent{"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

pub(super) async fn start(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    label: &str,
) -> Uuid {
    start_work(Some(pool),client,base,agent,token,label).await
}

pub(super) async fn start_work(
    historical: Option<&PgPool>,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    label: &str,
) -> Uuid {
    let row = response(
        client
            .post(base)
            .bearer_auth(token)
            .header("X-Editorial-Profile-Version", "1")
            .json(&json!({
                "label":label,"objective":format!("<p>{label}</p>"),"agent_id":agent,
                "forced_route":"EXEC","forced_effort":"standard"
            })),
        StatusCode::CREATED,
    )
    .await;
    let work: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
    if let Some(pool)=historical {
        native_text::historical::forced(pool, work).await;
    }
    response(
        client.post(format!("{base}/{work}/run")).bearer_auth(token),
        StatusCode::OK,
    )
    .await;
    work
}

pub(super) async fn finished(pool: &PgPool, id: Uuid) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (status, error): (String, Option<String>) =
                sqlx::query_as("SELECT status::text,last_error FROM work WHERE id=$1")
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            assert_ne!(status, "ERROR", "{error:?}");
            if status == "SUCCESS" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Work completed");
}

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    editor: i32,
    token: &str,
    provider: i32,
) {
    sqlx::query("UPDATE llm_providers SET api_key='synthetic-key',provider_type='openai_compatible' WHERE id=$1")
        .bind(provider).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
        WHERE code IN ('PROCESS_LAUNCH','PROCESS_READ','WORK_ACCESS') ON CONFLICT DO NOTHING",
    )
    .bind(editor)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema)
        VALUES('process','Process','','{}'),('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:fixture">
        <process id="held_process" isExecutable="true"><startEvent id="start"/><endEvent id="end"/>
        <sequenceFlow id="link" sourceRef="start" targetRef="end"/></process></definitions>"#;
    sqlx::query("WITH config AS(INSERT INTO share_configs(id,resource_kind,global_access)
                        VALUES(gen_random_uuid(),'process',1) RETURNING id)
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $1,s.id,$2,'Waiting',$2,$3,config.id,'process' FROM config,services s WHERE s.code='galaris'")
        .bind(agent).bind(FLOW).bind(xml).execute(pool).await.unwrap();
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='process' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','usage')")
        .bind(account).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'process_start',true,'enabled')",
    )
    .bind(account)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE params SET value='1' WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY'")
        .execute(pool)
        .await
        .unwrap();

    let parent = start(
        pool,
        client,
        base,
        agent,
        token,
        "Start the supplied process and wait for its result.",
    )
    .await;
    let (run, inference) =
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let waiting:Option<(Uuid,Uuid)>=sqlx::query_as(
                "SELECT r.id,i.id FROM process_runs r JOIN work_attempts a ON a.work_id=r.work_id
                 JOIN llm_inferences i ON a.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                 WHERE r.work_id=$1 AND a.data->'native_process_wait'=to_jsonb(r.await_work_id)
                   AND i.authority->'parked_tool'=to_jsonb(r.await_work_id) AND i.status='queued'")
                .bind(parent).fetch_optional(pool).await.unwrap();
                if let Some(p) = waiting {
                    return p;
                }
                let (status, error): (String, Option<String>) =
                    sqlx::query_as("SELECT status::text,last_error FROM work WHERE id=$1")
                        .bind(parent)
                        .fetch_one(pool)
                        .await
                        .unwrap();
                assert!(
                    !matches!(status.as_str(), "ERROR" | "SUCCESS"),
                    "{status} {error:?}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("The approved Process must suspend its caller");

    let other = start(pool, client, base, agent, token, "Independent activity").await;
    finished(pool, other).await;
    assert_eq!(physical_calls(pool, parent).await, 1);
    while crate::app::process::scheduled_worker::step_with_wait(pool, run)
        .await
        .unwrap()
    {}
    finished(pool, parent).await;
    assert_eq!(physical_calls(pool, parent).await, 2);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='completed' AND NOT authority ? 'parked_tool'
        FROM llm_inferences WHERE id=$1"
        )
        .bind(inference)
        .fetch_one(pool)
        .await
        .unwrap()
    );
}
