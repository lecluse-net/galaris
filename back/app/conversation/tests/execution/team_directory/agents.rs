use std::sync::Mutex;

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use reqwest::Url;

use super::{
    super::legacy_archive::{chat, configure_chat},
    *,
};
use crate::app::{
    chat::{deep_router, message_router},
    inference::transport::provider_transport,
};

const NAME: &str = "mcp__galaris__agent_list";
const CALL: &str = "toolu_synthetic_agent_directory";
const ANSWER: &str = "Le collègue synthétique est dans l’équipe.";

struct Provider {
    requests: Mutex<Vec<Value>>,
    pool: PgPool,
    team: i32,
    arguments: Value,
}

async fn answer(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let order = {
        let mut requests = provider.requests.lock().unwrap();
        let order = requests.len();
        requests.push(request);
        order
    };
    if matches!(order, 0 | 3) {
        directory_sse(
            order,
            json!({"type":"tool_use","id":CALL,"name":NAME,"input":{}}),
            json!({"type":"input_json_delta","partial_json":provider.arguments.to_string()}),
            "tool_use",
        )
    } else {
        directory_sse(
            order,
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":ANSWER}),
            "end_turn",
        )
    }
}

async fn retire_membership_before_the_next_generation(
    State(provider): State<Arc<Provider>>,
    request: Request,
    next: Next,
) -> Response {
    if !request.uri().path().ends_with("/v1/messages")
        || provider.requests.lock().unwrap().len() != 4
    {
        return next.run(request).await;
    }
    let (parts, wire) = request.into_parts();
    let body = to_bytes(wire, 1024 * 1024).await.unwrap();
    let payload: Value = serde_json::from_slice(&body).unwrap();
    if tool_result(&payload).is_some() {
        sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1")
            .bind(provider.team)
            .execute(&provider.pool)
            .await
            .unwrap();
    }
    next.run(Request::from_parts(parts, Body::from(body))).await
}

fn tool_result(request: &Value) -> Option<&str> {
    let block = request["messages"]
        .as_array()?
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == CALL)?;
    block["content"]
        .as_str()
        .or_else(|| block["content"][0]["text"].as_str())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_reads_the_scoped_agent_directory() {
    let pool = test_pool().await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let root = Scratch::new();
    let binary = PathBuf::from(std::env::var_os("GALARIS_TEST_CLAUDE_CLI").unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let room = Room::create(
        &pool,
        &format!("http://{}/v1", listener.local_addr().unwrap()),
    )
    .await;
    let connection = members::seed_connection(&pool, &room).await;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'team_list',false,'disabled'),($1,'team_members',false,'disabled'),($1,'agent_list',true,'enabled')
         ON CONFLICT ON CONSTRAINT uq_connection_function DO UPDATE SET enabled=EXCLUDED.enabled,state=EXCLUDED.state",
    ).bind(connection).execute(&pool).await.unwrap();
    let team_name = format!("Équipe synthétique {}", room.id.simple());
    let team: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id")
            .bind(&team_name)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(room.agent_id)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    let token = configure_chat(&pool, &room, &encryption).await;
    let provider = Arc::new(Provider {
        requests: Mutex::new(Vec::new()),
        pool: pool.clone(),
        team,
        arguments: json!({"team_id":team,"team_name":format!("  {}  ",team_name.to_uppercase()),"limit":1}),
    });
    let upstream = Router::new()
        .route("/v1/messages", post(answer))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let cancellation = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let routes = embedded_anthropic::routes()
        .layer(middleware::from_fn_with_state(
            provider.clone(),
            retire_membership_before_the_next_generation,
        ))
        .merge(message_router::routes())
        .merge(deep_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let execution = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary,
            root.path().to_owned(),
            Url::parse(&format!("{url}/api/llm/anthropic")).unwrap(),
        ),
    );
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption,
        execution,
        cancellation.clone(),
    ));
    let test = AssertUnwindSafe(async {
        let transport = provider_transport().unwrap();
        let client = transport.inner().unwrap();
        let endpoint = format!("{url}/api/chat/rooms/{}/messages", room.id);
        let (_, allowed) = chat(client, &pool, &endpoint, &token, "Trouve un collègue de l’équipe synthétique.").await;
        assert_eq!(settle(&pool, allowed).await, ("completed".into(), Some(ANSWER.into()), Some(1)));
        set_mode(&pool, connection, "ask").await;
        let (_, ask) = chat(client, &pool, &endpoint, &token, "Poursuis après le résultat précédent.").await;
        assert_eq!(settle(&pool, ask).await, ("completed".into(), Some(ANSWER.into()), Some(0)));
        set_mode(&pool, connection, "enabled").await;
        let (_, revoked) = chat(client, &pool, &endpoint, &token, "Vérifie une nouvelle fois la même équipe.").await;
        let (state, reply, uses) = settle(&pool, revoked).await;
        assert!(matches!(state.as_str(), "failed" | "interrupted"), "{state}");
        assert_eq!((reply, uses), (None, Some(1)));
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 4, "withdrawn membership prevented the next provider request");
        let tool = &requests[0]["tools"][0];
        assert_eq!(requests[0]["tools"].as_array().unwrap().len(), 1);
        assert_eq!(tool["name"], NAME);
        assert_eq!(tool["input_schema"], team_directory::DirectoryRead::Agents.schema());
        let receipt: Value = serde_json::from_str(tool_result(&requests[1]).unwrap()).unwrap();
        assert_eq!(receipt, json!({"items":[{"id":room.agent_id,"agent_id":room.agent_id,
            "resource_uri":format!("galaris://agent/{}",room.agent_id),"code":format!("reply-{}",room.id.simple()),
            "name":"Fixture Assistant","job_title":"","avatar_uri":null}],"count":1,"offset":0,"limit":1,
            "has_more":false,"next_offset":null}));
        // The proposal can be advertised but the model did not request it.
        assert!(requests[2]["tools"].as_array().is_none_or(|tools| tools.iter().all(|tool|tool["name"]==NAME)));
        assert!(tool_result(&requests[2]).is_none());
    }).catch_unwind().await;
    cancellation.cancel();
    worker.await.unwrap();
    server.abort();
    upstream.abort();
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(failure) = test {
        resume_unwind(failure);
    }
}

async fn set_mode(pool: &PgPool, connection: i32, state: &str) {
    sqlx::query("UPDATE public.connection_function_state SET state=$2, enabled=($2='enabled') WHERE connection_id=$1 AND function_name='agent_list'")
        .bind(connection).bind(state).execute(pool).await.unwrap();
}

async fn settle(pool: &PgPool, submission: Uuid) -> (String, Option<String>, Option<i64>) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let result: (String, Option<String>, Option<i64>) = sqlx::query_as(
                "SELECT d.state,m.text,(d.inference_admission->>'tool_calls_used')::bigint
                 FROM public.deep_submissions d LEFT JOIN public.messenger_messages m ON m.id=d.response_message_id WHERE d.id=$1",
            ).bind(submission).fetch_one(pool).await.unwrap();
            if !matches!(result.0.as_str(), "queued" | "running") { return result; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("Claude Deep should settle the agent directory fixture")
}
