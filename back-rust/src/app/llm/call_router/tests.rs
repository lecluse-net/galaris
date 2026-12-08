use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::llm::{
    document_summary::PRIVATE_REQUEST_FIELD,
    inference_router::ownership_tests::token,
    rig::provider_transport,
    store::{InferenceAuthority, InferenceStore},
};

async fn grant(pool: &PgPool, user: i32, privilege: &str) {
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT a.role_id,p.id FROM public.assignments a
         JOIN public.privileges p ON p.code=$2 WHERE a.user_id=$1",
    )
    .bind(user)
    .bind(privilege)
    .execute(pool)
    .await
    .unwrap();
}

async fn agent(pool: &PgPool, owner: i32, title: i32, name: &str) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,code,first_name,last_name)
         VALUES($1,$2,$3,$4,'Reader') RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("trace-{}", Uuid::new_v4().simple()))
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[derive(Default)]
struct Context {
    agent: Option<i32>,
    work: Option<Uuid>,
    round: Option<Uuid>,
    deep: Option<Uuid>,
    process: Option<Uuid>,
    inference_attempt: Option<Uuid>,
    archived: bool,
}

async fn call(pool: &PgPool, context: Context, date: &str, status: &str, prompt: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id,agent_id,work_id,conversation_round_id,deep_session_id,process_run_id,
            inference_attempt_id,deleted_at,started_at,created_at,updated_at,status,
            provider_name,effective_model,requested_model,stream,request_messages,
            prompt,system_prompt,response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,
            total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,purpose
         ) VALUES (
            $1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 THEN now() END,
            $9::text::timestamptz,$9::text::timestamptz,$9::text::timestamptz,$10,
            'Synthetic runtime','effective','requested',true,$11,$12,
            'You are the planner','  Partial response  ','  Partial reasoning  ',$13,
            '{}',3,2,5,0,0,0,0,CASE WHEN $3 IS NOT NULL THEN 'agent.exec' END
         )",
    )
    .bind(id)
    .bind(context.agent)
    .bind(context.work)
    .bind(context.round)
    .bind(context.deep)
    .bind(context.process)
    .bind(context.inference_attempt)
    .bind(context.archived)
    .bind(date)
    .bind(status)
    .bind(json!([{"role":"user","content":"Synthetic trace message"}]))
    .bind(prompt)
    .bind(json!([{"name":"tool_call","status":"running","arguments":{
        "name":"mcp__galaris__lookup",
        "arguments":"{\"key\":\"synthetic\"}",
    }}]))
    .execute(pool)
    .await
    .unwrap();
    id
}

fn ids(rows: &Value) -> Vec<Uuid> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_running_calls_http_keeps_live_scope_filters_and_private_traces() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let (owner, owner_token) = token(&pool, "running-owner", false).await;
    let (stranger, stranger_token) = token(&pool, "running-stranger", false).await;
    let (manager, manager_token) = token(&pool, "running-manager", true).await;
    let (unprivileged, unprivileged_token) = token(&pool, "running-unprivileged", false).await;
    grant(&pool, owner, "LLM_CALL_ACCESS").await;
    grant(&pool, stranger, "LLM_CALL_ACCESS").await;
    grant(&pool, manager, "LLM_CALL_CONTROL").await;

    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic trace title','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let owned = agent(&pool, owner, title, "Managed").await;
    let foreign = agent(&pool, stranger, title, "Foreign").await;
    let private_owner = agent(&pool, unprivileged, title, "Without privilege").await;

    let work: Uuid = sqlx::query_scalar(
        "INSERT INTO public.work (id,label,agent_id,objective,status,ai,cost)
         VALUES($1,'Trace work',$2,'  <p>Original objective</p>  ','EXEC',true,0) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(owned)
    .fetch_one(&pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic trace service','','{}') RETURNING id",
    )
    .bind(format!("trace-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(owned)
    .fetch_one(&pool)
    .await
    .unwrap();
    let room: Uuid = sqlx::query_scalar(
        "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,conversation_type)
         VALUES($1,$2,'synthetic-room','Synthetic room','direct') RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(connection)
    .fetch_one(&pool)
    .await
    .unwrap();
    let round: Uuid = sqlx::query_scalar(
        "INSERT INTO public.conversation_rounds (id,room_id) VALUES($1,$2) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(room)
    .fetch_one(&pool)
    .await
    .unwrap();
    let deep: Uuid = sqlx::query_scalar(
        "INSERT INTO public.deep_sessions (id,room_id,agent_id,requester_user_id,driver_code,target)
         VALUES($1,$2,$3,$4,'internal','{}') RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(room)
    .bind(owned)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    let process: Uuid = sqlx::query_scalar(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
         ), definition AS (
            INSERT INTO public.process_definitions (service_id,engine_process_id,label,share_id,share_kind)
            SELECT $2,'synthetic-process','Synthetic process',id,'process' FROM config RETURNING id
         )
         INSERT INTO public.process_runs (id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token)
         SELECT $3,id,$4,'native','synthetic-correlation','synthetic-callback' FROM definition RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(service)
    .bind(Uuid::new_v4())
    .bind(owned)
    .fetch_one(&pool)
    .await
    .unwrap();

    let private = Uuid::new_v4();
    let mut snapshot = json!({"prompt":"Private document content","llm_id":1});
    snapshot[PRIVATE_REQUEST_FIELD] = Value::Bool(true);
    let store = InferenceStore::new(pool.clone());
    store
        .create(
            private,
            &snapshot,
            &InferenceAuthority {
                requester_user_id: Some(owner),
                ..Default::default()
            },
            true,
        )
        .await
        .unwrap();
    let attempt = store.read(private).await.unwrap().attempts[0].id;

    const DAY: &str = "2028-07-14";
    const EVENING: &str = "2028-07-14T23:59:59Z";
    const MIDNIGHT: &str = "2028-07-14T00:00:00Z";
    let direct = call(
        &pool,
        Context {
            agent: Some(owned),
            ..Default::default()
        },
        EVENING,
        "running",
        "Scoped direct prompt",
    )
    .await;
    let by_work = call(
        &pool,
        Context {
            work: Some(work),
            ..Default::default()
        },
        MIDNIGHT,
        "running",
        "Superseded prompt",
    )
    .await;
    let by_round = call(
        &pool,
        Context {
            round: Some(round),
            deep: Some(deep),
            ..Default::default()
        },
        "2028-07-14T00:00:01Z",
        "running",
        "Scoped room prompt",
    )
    .await;
    let by_process = call(
        &pool,
        Context {
            process: Some(process),
            ..Default::default()
        },
        "2028-07-14T00:00:02Z",
        "running",
        "Scoped process prompt",
    )
    .await;
    let outside = call(
        &pool,
        Context {
            agent: Some(foreign),
            ..Default::default()
        },
        EVENING,
        "running",
        "Foreign prompt",
    )
    .await;
    let no_privilege = call(
        &pool,
        Context {
            agent: Some(private_owner),
            ..Default::default()
        },
        EVENING,
        "running",
        "Unprivileged owner source",
    )
    .await;
    let private_call = call(
        &pool,
        Context {
            agent: Some(owned),
            inference_attempt: Some(attempt),
            ..Default::default()
        },
        EVENING,
        "running",
        "Private document content",
    )
    .await;
    let archived = call(
        &pool,
        Context {
            agent: Some(owned),
            archived: true,
            ..Default::default()
        },
        EVENING,
        "running",
        "Archived trace",
    )
    .await;
    let terminal = call(
        &pool,
        Context {
            agent: Some(owned),
            ..Default::default()
        },
        EVENING,
        "completed",
        "Terminal trace",
    )
    .await;
    call(
        &pool,
        Context {
            agent: Some(owned),
            ..Default::default()
        },
        "2028-07-15T00:00:00Z",
        "running",
        "Next UTC day",
    )
    .await;

    let mut tx = pool.begin().await.unwrap();
    for (scope, id, expected) in [
        (Some(owner), by_round, true),
        (Some(owner), by_process, true),
        (Some(owner), by_work, true),
        (Some(owner), terminal, true),
        (Some(stranger), direct, false),
        (None, outside, true),
        (None, private_call, false),
        (None, archived, false),
    ] {
        assert_eq!(visible_notice(&mut tx, scope, id).await.unwrap(), expected);
    }
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/llm-calls/running",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let filters = format!("date_from={DAY}&date_to={DAY}");
    let scoped = format!("{url}?{filters}");
    let read = |params: &str, token: &str| client.get(params).bearer_auth(token).send();
    let data = read(&scoped, &owner_token).await.unwrap();
    assert_eq!(data.status(), StatusCode::OK);
    let data: Value = serde_json::from_slice(&data.bytes().await.unwrap()).unwrap();
    assert_eq!(ids(&data), [direct, by_process, by_round, by_work]);
    assert_eq!(data[0]["agent_name"], "Managed Reader");
    assert_eq!(data[0]["call_type"], "planning");
    assert_eq!(data[0]["purpose"], "agent.planning");
    assert_eq!(
        data[0]["request_messages"][0]["content"],
        "Synthetic trace message"
    );
    assert_eq!(data[0]["response_text"], "Partial response");
    assert_eq!(data[0]["tool_calls"][0]["name"], "lookup");
    assert_eq!(data[0]["tool_calls"][0]["arguments"]["key"], "synthetic");
    assert_eq!(data[1]["process_label"], "Synthetic process");
    assert_eq!(data[2]["deep_room_id"], json!(room));
    assert_eq!(data[2]["purpose"], "conversation.text");
    assert_eq!(data[3]["task_id"], json!(work));
    assert_eq!(data[3]["task_label"], "Trace work");
    assert_eq!(data[3]["task_status"], "EXEC");
    assert_eq!(data[3]["prompt"], "<p>Original objective</p>");

    for (suffix, expected) in [
        (format!("{filters}&limit=1"), vec![direct]),
        (format!("{filters}&deep_room_id={room}"), vec![by_round]),
        (format!("{filters}&deep_room_id={}", Uuid::new_v4()), vec![]),
    ] {
        let response = read(&format!("{url}?{suffix}"), &owner_token)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            ids(&serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()),
            expected
        );
    }

    let view = read(&scoped, &stranger_token).await.unwrap();
    assert_eq!(
        ids(&serde_json::from_slice(&view.bytes().await.unwrap()).unwrap()),
        [outside]
    );
    let all = read(&scoped, &manager_token).await.unwrap();
    assert_eq!(all.status(), StatusCode::OK);
    let bytes = all.bytes().await.unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let all: Value = serde_json::from_slice(&bytes).unwrap();
    let top = ids(&all);
    let mut tied = vec![direct, outside, no_privilege];
    tied.sort_unstable_by(|a, b| b.cmp(a));
    tied.extend([by_process, by_round, by_work]);
    assert_eq!(top, tied);
    for hidden in [
        "Private document content",
        "Archived trace",
        "Terminal trace",
        "Next UTC day",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }

    assert_eq!(
        client.get(&scoped).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let denied = read(&scoped, &unprivileged_token).await.unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(
        !denied
            .text()
            .await
            .unwrap()
            .contains("Unprivileged owner source")
    );
    for query in [
        "limit=0",
        "limit=51",
        "date_from=2028-13-14",
        "deep_room_id=bad",
    ] {
        assert_eq!(
            read(&format!("{url}?{query}"), &owner_token)
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }

    sqlx::query(
        "UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1
         AND role_id IN (SELECT role_id FROM public.role_privileges rp
                         JOIN public.privileges p ON p.id=rp.privilege_id WHERE p.code='LLM_CALL_ACCESS')",
    )
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    let revoked = read(&scoped, &owner_token).await.unwrap();
    assert_eq!(revoked.status(), StatusCode::FORBIDDEN);
    assert!(
        !revoked
            .text()
            .await
            .unwrap()
            .contains("Scoped direct prompt")
    );

    sqlx::query("UPDATE public.users SET is_active=false WHERE id=$1")
        .bind(manager)
        .execute(&pool)
        .await
        .unwrap();
    let disabled = read(&scoped, &manager_token).await.unwrap();
    assert_eq!(disabled.status(), StatusCode::UNAUTHORIZED);
    assert!(!disabled.text().await.unwrap().contains("Foreign prompt"));
    server.abort();
}
