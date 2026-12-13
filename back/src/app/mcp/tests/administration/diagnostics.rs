use super::*;
use axum::{
    Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

async fn probe(
    State(counter): State<Arc<AtomicUsize>>,
    headers: axum::http::HeaderMap,
    Json(data): Json<Value>,
) -> Response {
    assert!(!headers.contains_key("authorization"));
    let result = match data["method"].as_str().unwrap() {
        "initialize" => {
            counter.fetch_add(1, Ordering::SeqCst);
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}}})
        }
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            json!({"tools":[{"name":"safe","description":"Synthetic","inputSchema":{"type":"object","properties":{}}},{"name":"private","inputSchema":{"type":"object"}}]})
        }
        _ => panic!("Diagnostic must not execute a remote tool"),
    };
    Json(json!({"jsonrpc":"2.0","id":data["id"],"result":result})).into_response()
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let code = format!("probe{}", Uuid::new_v4().simple());
    let protocol =
        json!({"type":"http","url":format!("http://{}/rpc",socket.local_addr().unwrap())});
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,mcp_config)
        VALUES ($1,'Test diagnostic','','{}',$2) RETURNING id",
    )
    .bind(&code)
    .bind(&protocol)
    .fetch_one(pool)
    .await?;
    let connection:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id").bind(agent).bind(service).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'private',false,'disabled')").bind(connection).execute(pool).await?;
    let counter = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/rpc", post(probe))
        .with_state(counter.clone());
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let call = |name: &str, args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":meta}),
        )
    };
    for (name, args) in [
        (
            "service_connection_test",
            json!({"service_code":code,"agent_id":peer}),
        ),
        ("service_mcp_test", json!({"candidate":protocol})),
    ] {
        let denied = response(call(name, args, json!({})), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    }
    for (index, (name, args)) in [
        ("service_mcp_test", json!({"service_code":code})),
        (
            "service_connection_test",
            json!({"service_code":code,"agent_id":agent}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let pending = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{pending}"
        );
        let id: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
        assert_eq!(
            response(
                client
                    .post(format!("{approvals}/{id}/answer"))
                    .bearer_auth(session)
                    .json(&json!({"approved":true})),
                StatusCode::OK
            )
            .await["accepted"],
            true
        );
        assert_eq!(counter.load(Ordering::SeqCst), index);
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{done}");
        let report: Value = serde_json::from_str(
            done["result"]["structuredContent"]["result"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(report["diagnostic"]["success"], true, "{report}");
        assert_eq!(report["diagnostic"]["total"], 1, "{report}");
        assert_eq!(report["diagnostic"]["tools"][0]["description"], "Synthetic");
        assert_eq!(
            response(call(name, args.clone(), meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        if index == 1 {
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                .bind(connection)
                .execute(pool)
                .await?;
            assert_eq!(
                response(call(name, args, meta.clone()), StatusCode::OK).await["result"]["isError"],
                true
            );
        }
        assert_eq!(counter.load(Ordering::SeqCst), index + 1);
        sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await?;
    }
    task.abort();
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(service)
        .execute(pool)
        .await?;
    Ok(())
}
