use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::inference::{
    call_read::{archived_notice, visible_notice},
    document_summary::PRIVATE_REQUEST_FIELD,
    inference_router::ownership_tests::token,
    transport::provider_transport,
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

fn many_ids(name: &str, last: Uuid) -> String {
    (0..50)
        .map(|_| Uuid::new_v4())
        .chain([last])
        .map(|id| format!("{name}={id}"))
        .collect::<Vec<_>>()
        .join("&")
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_running_calls_http_keeps_live_scope_filters_and_private_traces() {
    crate::core::tls::install_default();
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
        axum::serve(
            listener,
            routes()
                .merge(control_routes())
                .merge(crate::app::inference::run_usage::routes())
                .with_state(state),
        )
        .await
        .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let filters = format!("date_from={DAY}&date_to={DAY}");
    let scoped = format!("{url}?{filters}");
    let read = |params: &str, token: &str| client.get(params).bearer_auth(token).send();
    let base = url.strip_suffix("/running").unwrap();
    let work_filter = format!("{base}?{}&limit=501", many_ids("work_ids", work));
    let filtered = read(&work_filter, &owner_token).await.unwrap();
    assert_eq!(filtered.status(), StatusCode::OK);
    let filtered: Value = serde_json::from_slice(&filtered.bytes().await.unwrap()).unwrap();
    assert_eq!(ids(&filtered), [by_work]);
    for id in [outside, private_call, archived] {
        assert_eq!(
            read(&format!("{base}/{id}"), &owner_token)
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        read(&format!("{base}/{terminal}"), &owner_token)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        read(&format!("{base}/history"), &unprivileged_token)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "UPDATE llm_calls SET is_subscription=true, cost=0, inference_cost=2.5,
            fallback_reason='personal subscription policy denied the primary' WHERE id=$1",
    )
    .bind(direct)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llm_calls SET cost=1.5 WHERE id=$1")
        .bind(archived)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE llm_calls SET fallback_reason='MailSubscriptionAccessError: legacy refusal',
            error='subscription_denied' WHERE id=$1",
    )
    .bind(terminal)
    .execute(&pool)
    .await
    .unwrap();
    for errors in [false, true] {
        let response = read(
            &format!("{base}/history?{filters}&errors_only={errors}"),
            &owner_token,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let page: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(page["total"], if errors { 0 } else { 1 });
        assert_eq!(page["summary"]["completed"], 1);
        assert_eq!(page["summary"]["running"], 4);
        assert_eq!(page["summary"]["total_cost"], 1.5);
        if !errors {
            assert_eq!(ids(&page["items"]), [terminal]);
            assert!(page["items"][0].get("is_subscription").is_none());
            assert_eq!(
                page["items"][0]["error"],
                "This inference cannot use the configured model connection."
            );
            assert_eq!(
                page["items"][0]["fallback_reason"],
                "primary model connection unavailable"
            );
        }
    }
    let data = read(&scoped, &owner_token).await.unwrap();
    assert_eq!(data.status(), StatusCode::OK);
    let data: Value = serde_json::from_slice(&data.bytes().await.unwrap()).unwrap();
    assert_eq!(ids(&data), [direct, by_process, by_round, by_work]);
    assert_eq!(data[0]["cost"], 0.0);
    assert_eq!(data[0]["inference_cost"], 2.5);
    assert_eq!(
        data[0]["fallback_reason"],
        "primary model connection unavailable"
    );
    for call in data.as_array().unwrap() {
        assert!(call.get("is_subscription").is_none());
    }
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
    assert_eq!(data[3]["work_id"], json!(work));
    assert_eq!(data[3]["work_label"], "Trace work");
    assert_eq!(data[3]["work_status"], "EXEC");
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
        "limit=-1",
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
    for suffix in [
        "?limit=0",
        "?work_ids=bad",
        "?agent_run_ids=bad",
        "/history?page=0",
        "/history?page_size=0",
        "/history?page=9223372036854775807&page_size=2",
    ] {
        assert_eq!(
            read(&format!("{base}{suffix}"), &owner_token).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    // Aggregate the whole logical run, including archived calls. A hidden
    // runtime credential must own every contributing call.
    let run = Uuid::new_v4();
    sqlx::query("UPDATE llm_calls SET agent_run_id=$1 WHERE id IN ($2,$3)")
        .bind(run)
        .bind(terminal)
        .bind(archived)
        .execute(&pool)
        .await
        .unwrap();
    let runtime = format!("mcp_synthetic-runtime-{}", Uuid::new_v4());
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(runtime.as_bytes()));
    sqlx::query(
        "INSERT INTO agent_mcp_tokens(agent_id,token_hash,token_encrypted,enabled,hidden)
        VALUES($1,$2,'synthetic',true,true)",
    )
    .bind(owned)
    .bind(&hash)
    .execute(&pool)
    .await
    .unwrap();
    let usage_url = format!(
        "{}/llm/openai/runs/{run}/usage",
        base.strip_suffix("/llm-calls").unwrap()
    );
    for bearer in [&owner_token, &runtime] {
        let response = read(&usage_url, bearer).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let usage: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(usage["requests"], 2);
        assert_eq!(usage["input_tokens"], 6);
        assert_eq!(usage["cost"], 1.5);
        assert_eq!(usage["token_quality"], "partial");
    }
    // Accounting must include calls beyond any display limit, including
    // archived charges. Ownership must also cover the last of those calls.
    let long_run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.llm_calls(id,agent_id,agent_run_id,deleted_at,started_at,
         created_at,updated_at,completed_at,status,provider_name,effective_model,requested_model,
         stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
         input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
         reasoning_tokens,duration,cost,inference_cost,cost_estimated)
         SELECT gen_random_uuid(),$1,$2,now(),now()+n*interval '1 microsecond',
         now(),now(),now()+interval '1 second','completed','Synthetic','fixture','fixture',
         false,'[]','','','','','[]','{}',1,0,1,0,0,0,0,0.001,0.001,false
         FROM generate_series(1,10001) AS n",
    )
    .bind(owned)
    .bind(long_run)
    .execute(&pool)
    .await
    .unwrap();
    let long_url = usage_url.replace(&run.to_string(), &long_run.to_string());
    let response = read(&long_url, &runtime).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let total: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(total["requests"], 10_001);
    assert_eq!(total["input_tokens"], 10_001);
    assert_eq!(total["cost_quality"], "exact");
    assert!((total["cost"].as_f64().unwrap() - 10.001).abs() < 1e-8);
    sqlx::query(
        "UPDATE public.llm_calls SET agent_id=NULL WHERE id=(
        SELECT id FROM public.llm_calls WHERE agent_run_id=$1 ORDER BY started_at DESC LIMIT 1)",
    )
    .bind(long_run)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        read(&long_url, &runtime).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE llm_calls SET agent_run_id=$1 WHERE id=$2")
        .bind(run)
        .bind(outside)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read(&usage_url, &runtime).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE agent_mcp_tokens SET enabled=false WHERE token_hash=$1")
        .bind(hash)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read(&usage_url, &runtime).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    let delete = |id: Uuid, token: &str| {
        client
            .delete(format!("{base}/{id}"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        delete(terminal, &owner_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let cleanup = || {
        client
            .delete(format!("{base}/cleanup"))
            .bearer_auth(&owner_token)
            .send()
    };
    assert_eq!(cleanup().await.unwrap().status(), StatusCode::FORBIDDEN);
    grant(&pool, owner, "LLM_CALL_PURGE").await;
    assert_eq!(
        delete(outside, &owner_token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        delete(private_call, &owner_token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        delete(direct, &owner_token).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE llm_calls SET completed_at=started_at, cost=2.5, prompt=repeat('é',600) WHERE id=$1")
        .bind(terminal).execute(&pool).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            delete(terminal, &owner_token).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
    }
    let archived_row:(i32,String,Value,f64)=sqlx::query_as(
        "SELECT char_length(prompt),response_text,tool_calls,cost FROM llm_calls WHERE id=$1 AND deleted_at IS NOT NULL AND usage->>'trace_retention'='expired'"
    ).bind(terminal).fetch_one(&pool).await.unwrap();
    assert_eq!(
        archived_row,
        (
            500,
            String::new(),
            json!([{"name":"mcp__galaris__lookup","status":"running"}]),
            2.5
        )
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(
        archived_notice(&mut tx, Some(owner), terminal)
            .await
            .unwrap()
    );
    assert!(
        !archived_notice(&mut tx, Some(stranger), terminal)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    let operation = Uuid::new_v4();
    store
        .create(
            operation,
            &json!({"prompt":"Synthetic","llm_id":1}),
            &InferenceAuthority {
                requester_user_id: Some(owner),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert!(store.claim(operation).await.unwrap().is_some());
    let current = store.read(operation).await.unwrap().attempts[0].id;
    // Bulk purge crosses its 100-row boundary, without moving a foreign
    // account's completed trace or the owner's still-running call.
    let cleanup_run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO llm_calls(id,agent_id,agent_run_id,started_at,completed_at,status,
        provider_name,effective_model,requested_model,stream,request_messages,prompt,system_prompt,
        response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,
        cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,cost,created_at,updated_at)
        SELECT gen_random_uuid(),CASE WHEN n=0 THEN $1 ELSE $2 END,$3,now(),now(),'completed',
        'synthetic','model','model',false,'[]','request','','retained response','','[]','{}',
        3,2,5,0,0,0,0,0.25,now(),now() FROM generate_series(0,101) AS n",
    )
    .bind(foreign)
    .bind(owned)
    .bind(cleanup_run)
    .execute(&pool)
    .await
    .unwrap();
    for _ in 0..2 {
        assert_eq!(cleanup().await.unwrap().status(), StatusCode::NO_CONTENT);
    }
    let counts:(i64,i64,f64)=sqlx::query_as("SELECT
        count(*) FILTER(WHERE agent_id=$1 AND deleted_at IS NOT NULL AND response_text=''),
        count(*) FILTER(WHERE agent_id=$2 AND deleted_at IS NULL AND response_text='retained response'),
        sum(cost)::float8 FROM llm_calls WHERE agent_run_id=$3")
        .bind(owned).bind(foreign).bind(cleanup_run).fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (101, 1, 25.5));
    assert_eq!(
        read(&format!("{base}/{direct}"), &owner_token)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let controlled = call(
        &pool,
        Context {
            agent: Some(owned),
            inference_attempt: Some(current),
            ..Default::default()
        },
        EVENING,
        "running",
        "Stop request",
    )
    .await;
    let stop = |token: &str| {
        client
            .post(format!("{base}/{controlled}/stop"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        stop(&owner_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for _ in 0..2 {
        assert_eq!(
            stop(&manager_token).await.unwrap().status(),
            StatusCode::ACCEPTED
        );
    }
    let commands: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM llm_inference_commands WHERE attempt_id=$1 AND action='stop'",
    )
    .bind(current)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(commands, 1);

    // The autonomous endpoint cannot stop Python or an unknown future
    // runtime. Only the coexistence entry may wake the old worker.
    let legacy = Uuid::new_v4();
    store
        .create(
            legacy,
            &json!({"prompt":"Synthetic","llm_id":1}),
            &InferenceAuthority {
                requester_user_id: Some(owner),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert!(store.claim(legacy).await.unwrap().is_some());
    let attempt = store.read(legacy).await.unwrap().attempts[0].id;
    let physical = call(
        &pool,
        Context {
            agent: Some(owned),
            inference_attempt: Some(attempt),
            ..Default::default()
        },
        EVENING,
        "running",
        "Legacy stop",
    )
    .await;
    for (schema, valid) in [
        ("synthetic.future/v1", false),
        ("galaris.text-inference-request/v1", false),
        (super::super::store::REQUEST_VERSION, true),
        (super::super::store::REQUEST_VERSION, true),
    ] {
        sqlx::query("UPDATE llm_inferences SET request=jsonb_set(request,'{schema_version}',to_jsonb($2::text)) WHERE id=$1")
            .bind(legacy).bind(schema).execute(&pool).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        let result =
            super::super::store::supervision::stop(&mut tx, physical, Some(owner))
                .await;
        if valid {
            result.unwrap();
            tx.commit().await.unwrap();
        } else {
            assert!(matches!(
                result,
                Err(super::super::store::StoreError::Conflict(_))
            ));
            tx.rollback().await.unwrap();
        }
    }
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT status='stopping' AND (SELECT count(*) FROM llm_inference_commands
         WHERE inference_id=$1 AND attempt_id=$2 AND action='stop')=1 FROM llm_inferences WHERE id=$1"
    ).bind(legacy).bind(attempt).fetch_one(&pool).await.unwrap());

    // Reuse archived synthetic charges after the accounting checks. The
    // last identifier in a long filter must still select the authorized run.
    sqlx::query(
        "WITH selected AS (
            SELECT id, row_number() OVER (ORDER BY started_at, id) AS n
            FROM public.llm_calls WHERE agent_run_id=$1 AND agent_id=$2
         )
         UPDATE public.llm_calls c SET deleted_at=NULL,
            started_at=timestamptz '2090-05-04 00:00:00+00' + s.n * interval '1 second',
            status=CASE WHEN s.n<=52 THEN 'running' ELSE 'completed' END,
            completed_at=CASE WHEN s.n>52 THEN timestamptz '2090-05-04 01:00:00+00' END
         FROM selected s WHERE c.id=s.id AND s.n<=554",
    )
    .bind(long_run)
    .bind(owned)
    .execute(&pool)
    .await
    .unwrap();
    let page = async |suffix: &str| {
        let response = read(&format!("{base}{suffix}"), &owner_token).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap()
    };
    let runs = many_ids("agent_run_ids", long_run);
    let selected = page(&format!("?{runs}&limit=501")).await;
    assert_eq!(ids(&selected).len(), 501);
    let day = "date_from=2090-05-04&date_to=2090-05-04";
    assert_eq!(ids(&page(&format!("/running?{day}&limit=51")).await).len(), 51);
    let first = page(&format!("/history?{day}&page_size=501")).await;
    let last = page(&format!("/history?{day}&page_size=501&page=2")).await;
    assert_eq!(first["total"], 502);
    assert_eq!(first["page_size"], 501);
    let first = ids(&first["items"]);
    let last = ids(&last["items"]);
    assert_eq!(first.len(), 501);
    assert_eq!(last.len(), 1);
    assert!(!first.contains(&last[0]));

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
