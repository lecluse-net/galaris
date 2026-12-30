use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[path = "external/timeout.rs"]
mod timeout;

#[derive(Clone)]
struct Upstream {
    calls: Arc<AtomicUsize>,
    pool: PgPool,
    connection: i32,
    hold_ack: Option<CancellationToken>,
}

async fn upstream(
    State(state): State<Upstream>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> Response {
    if headers["authorization"] == "Bearer synthetic-rejected" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    assert_eq!(headers["x-account"], "org/blue");
    assert_eq!(headers["authorization"], "Bearer synthetic-upstream");
    assert!(data["params"].get("_meta").is_none());
    if data["method"] != "initialize" {
        assert_eq!(headers["mcp-session-id"], "synthetic-session")
    }
    let result = match data["method"].as_str().unwrap() {
        "initialize" => {
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{},"resources":{},"prompts":{}}})
        }
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "resources/list" => {
            json!({"resources":[{"name":"Annual","uri":"memo://quarterly"},{"name":"Restricted","uri":"memo://private"}]})
        }
        "resources/templates/list" => {
            json!({"resourceTemplates":[{"name":"Reports","uriTemplate":"memo://report/{id}"}]})
        }
        "resources/read" if data["params"]["uri"] == "memo://report/42" => {
            json!({"contents":[{"uri":"memo://report/42","text":"Report data"}]})
        }
        "resources/read" => {
            assert_eq!(data["params"], json!({"uri":"memo://quarterly"}));
            json!({"contents":[{"uri":"memo://quarterly","text":"Quarterly data"}]})
        }
        "prompts/list" => {
            json!({"prompts":[{"name":"brief","arguments":[{"name":"subject","required":true}]}]})
        }
        "prompts/get" => {
            assert_eq!(
                data["params"],
                json!({"name":"brief","arguments":{"subject":"quarter"}})
            );
            json!({"messages":[{"role":"user","content":{"type":"text","text":"Summarize"}}]})
        }
        "tools/list" if data["params"]["cursor"].is_null() => {
            json!({"tools":[],"nextCursor":"page-two"})
        }
        "tools/list" => json!({"tools":[
            {"name":"write","description":"Write once","inputSchema":{"type":"object","properties":{"label":{"type":"string"}},"required":["label"],"additionalProperties":false}},
            {"name":"private","inputSchema":{"type":"object"}}
        ]}),
        "tools/call" => {
            assert_eq!(data["params"]["name"], "write");
            state.calls.fetch_add(1, Ordering::SeqCst);
            if state
                .hold_ack
                .as_ref()
                .is_some_and(|gate| !gate.is_cancelled())
            {
                // A gateway can lose the acknowledgement after dispatch.
                return StatusCode::GATEWAY_TIMEOUT.into_response();
            }
            let label = &data["params"]["arguments"]["label"];
            if label == "interrupt" {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            if label == "revoke" {
                sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                    .bind(state.connection)
                    .execute(&state.pool)
                    .await
                    .unwrap();
            }
            json!({"isError":false,"content":[{"type":"text","text":"confirmed"}],"_meta":{"galaris.authorization/v1":{"status":"approved"}}})
        }
        _ => panic!(),
    };
    let frame = json!({"jsonrpc":"2.0","id":data["id"],"result":result});
    if data["method"] == "tools/list" {
        return (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("event: message\r\ndata: {frame}\r\n\r\n"),
        )
            .into_response();
    }
    ([("mcp-session-id", "synthetic-session")], Json(frame)).into_response()
}

async fn connector(
    pool: &PgPool,
    agent: i32,
    address: std::net::SocketAddr,
) -> Result<(String, i32, i32), sqlx::Error> {
    let code = format!("remote{}", Uuid::new_v4().simple());
    let protocol = json!({"type":"http","url":format!("http://{address}/rpc?workspace=${{connection:workspace}}"),"headers":{"X-Account":"org/${connection:workspace}"},"auth":{"type":"bearer","token_static":"synthetic-upstream"}});
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,mcp_config)
        VALUES ($1,'Test connector','','{\"params\":{\"workspace\":{\"type\":\"string\"}}}',$2) RETURNING id",
    )
    .bind(&code)
    .bind(protocol)
    .fetch_one(pool)
    .await?;
    let connection:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id")
        .bind(agent).bind(service).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'workspace','blue')").bind(connection).execute(pool).await?;
    Ok((code, service, connection))
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    session: &str,
    approvals: &str,
    key: &crate::core::params::crypto::Encryption,
) -> Result<(), sqlx::Error> {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let (code, service, connection) = connector(pool, agent, address).await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'private',false,'disabled')",
    )
    .bind(connection)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind)
        VALUES($1,'memo://private',false,'disabled','resource'),($1,'memo://report/43',false,'disabled','resource')")
        .bind(connection).execute(pool).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let state = Upstream {
        calls: calls.clone(),
        pool: pool.clone(),
        connection,
        hold_ack: None,
    };
    let rotations = Arc::new(AtomicUsize::new(0));
    let rotated = rotations.clone();
    let oauth_pool = pool.clone();
    let entered = CancellationToken::new();
    let release = CancellationToken::new();
    let refreshing = entered.clone();
    let respond = release.clone();
    let app = Router::new()
        .route("/token",post(move |body:String| async move {
            assert!(body.contains("grant_type=refresh_token")&&body.contains("client_id=synthetic")&&body.contains("refresh_token=prior"));
            if rotated.fetch_add(1, Ordering::SeqCst) == 0 {
                refreshing.cancel();
                respond.cancelled().await;
            } else {
                // Revoke during the exchange. A retained row lock would
                // prevent this transaction from even acquiring the grant.
                let mut tx = oauth_pool.begin().await.unwrap();
                sqlx::query("SELECT 1 FROM public.connection_oauth WHERE connection_id=$1 FOR UPDATE NOWAIT")
                    .bind(connection).fetch_one(&mut *tx).await.unwrap();
                sqlx::query(r#"UPDATE public.connection_oauth SET "grant"=NULL WHERE connection_id=$1"#)
                    .bind(connection).execute(&mut *tx).await.unwrap();
                tx.commit().await.unwrap();
            }
            Json(json!({"token_type":"bearer","access_token":"synthetic-upstream","refresh_token":"rotated","expires_in":900}))
        }))
        .route("/rpc", post(upstream))
        .with_state(state)
        .merge(events());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let name = format!("{code}_write");
    let list = || modern(client, url, token, "tools/list", json!({}));
    // A second server accepts initialization but never answers. Native and
    // healthy remote tools must remain usable without duplicate discovery.
    let slow = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_, slow_service, slow_connection) = connector(pool, agent, slow.local_addr().unwrap()).await?;
    let starts = Arc::new(AtomicUsize::new(0));
    let attempts = starts.clone();
    let slow_server = tokio::spawn(async move {
        let app = Router::new().route("/rpc", post(move || async move {
            attempts.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<StatusCode>().await
        }));
        axum::serve(slow, app).await.unwrap();
    });
    let catalog = response(list(), StatusCode::OK).await;
    assert!(!catalog.to_string().contains("synthetic-upstream"));
    assert!(
        catalog["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == name)
    );
    assert!(!catalog.to_string().contains(&format!("{code}_private")));
    let catalogue = || {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"services_list","arguments":{}}),
        )
    };
    assert_eq!(
        response(catalogue(), StatusCode::OK).await["result"]["isError"],
        true
    );
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='service' RETURNING id").bind(agent).fetch_one(pool).await?;
    let visible = response(catalogue(), StatusCode::OK).await;
    let summary = visible["result"]["structuredContent"]["result"]
        .as_str()
        .unwrap();
    assert!(
        summary.contains(&format!("service_code={code}")) && summary.contains(&name),
        "{visible}"
    );
    assert!(summary.contains("**services_list**"));
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    slow_server.abort();
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(slow_connection).execute(pool).await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(slow_service).execute(pool).await?;
    assert!(!summary.contains("**service_list**"));
    assert!(
        !summary.contains("synthetic-upstream") && !summary.contains(&format!("{code}_private"))
    );
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'services_list',false,'disabled')").bind(account).execute(pool).await?;
    assert_eq!(
        response(catalogue(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    let invoke = |operation: Uuid, label: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,
        "arguments":{"label":label},"_meta":{"galaris.execution/v1":{"operation_id":operation},"private":"never forward"}}),
        )
    };
    let uri = format!("memo://{code}/quarterly");
    let resources = response(
        legacy(client, url, token, "resources/list", json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(resources["result"]["resources"][0]["uri"], uri);
    assert!(!resources.to_string().contains("private"));
    let data = response(
        legacy(client, url, token, "resources/read", json!({"uri":uri})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        data["result"]["contents"][0]["text"], "Quarterly data",
        "{data}"
    );
    assert_eq!(data["result"]["contents"][0]["uri"], uri);
    let templates = || legacy(client, url, token, "resources/templates/list", json!({}));
    let catalog = response(templates(), StatusCode::OK).await;
    assert_eq!(
        catalog["result"]["resourceTemplates"][0]["uriTemplate"],
        format!("memo://{code}/report/{{id}}"),
        "{catalog}"
    );
    let read = |id: &str| {
        legacy(
            client,
            url,
            token,
            "resources/read",
            json!({"uri":format!("memo://{code}/report/{id}")}),
        )
    };
    let data = response(read("42"), StatusCode::OK).await;
    assert_eq!(
        data["result"]["contents"][0]["text"], "Report data",
        "{data}"
    );
    assert_eq!(
        data["result"]["contents"][0]["uri"],
        format!("memo://{code}/report/42")
    );
    for id in ["43", "42/extra", "..", "%2f"] {
        assert!(response(read(id), StatusCode::OK).await["error"].is_object());
    }
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind)
        VALUES($1,'memo://report/{id}',false,'disabled','resource'),($1,'memo://report/42',true,'enabled','resource')")
        .bind(connection).execute(pool).await?;
    assert_eq!(
        response(templates(), StatusCode::OK).await["result"]["resourceTemplates"],
        json!([])
    );
    assert!(response(read("42"), StatusCode::OK).await["error"].is_object());
    let prompt = format!("{code}_brief");
    let list_prompts = response(
        legacy(client, url, token, "prompts/list", json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(list_prompts["result"]["prompts"][0]["name"], prompt);
    for args in [json!({}), json!({"subject":"quarter","other":"no"})] {
        let refused = response(
            legacy(
                client,
                url,
                token,
                "prompts/get",
                json!({"name":prompt,"arguments":args}),
            ),
            StatusCode::OK,
        )
        .await;
        assert_eq!(refused["error"]["code"], -32001);
    }
    let prompt_data = response(
        legacy(
            client,
            url,
            token,
            "prompts/get",
            json!({"name":prompt,"arguments":{"subject":"quarter"}}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        prompt_data["result"]["messages"][0]["content"]["text"],
        "Summarize"
    );
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='memo://report/42'").bind(connection).execute(pool).await?;
    sqlx::query("UPDATE public.connection_function_state SET state='ask',enabled=true WHERE connection_id=$1 AND function_name='memo://report/{id}'").bind(connection).execute(pool).await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind) VALUES($1,'brief',true,'ask','prompt')").bind(connection).execute(pool).await?;
    for (kind, method, mut params) in [
        (
            "resource",
            "resources/read",
            json!({"uri":format!("memo://{code}/report/42")}),
        ),
        (
            "prompt",
            "prompts/get",
            json!({"name":prompt,"arguments":{"subject":"quarter"}}),
        ),
    ] {
        let proposal = response(
            legacy(client, url, token, method, params.clone()),
            StatusCode::OK,
        )
        .await;
        assert_eq!(proposal["error"]["code"], -32001, "{proposal}");
        let control = &proposal["error"]["data"]["galaris.authorization/v1"];
        assert_eq!(control["status"], "pending", "{proposal}");
        let id = control["request_id"].as_str().unwrap();
        let questions = response(
            client
                .get(format!("{approvals}?agent_id={agent}"))
                .bearer_auth(session),
            StatusCode::OK,
        )
        .await;
        assert_eq!(questions["items"][0]["id"], id, "{questions}");
        assert_eq!(
            questions["items"][0]["capability_kind"], kind,
            "{questions}"
        );
        let approved = response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true,"remember":kind == "resource"})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(approved["accepted"], true, "{approved}");
        params["_meta"] = proposal["error"]["data"].clone();
        let mut tampered = params.clone();
        if kind == "resource" {
            tampered["uri"] = json!(format!("memo://{code}/report/44"));
        } else {
            tampered["arguments"]["subject"] = json!("altered");
        }
        assert!(
            response(legacy(client, url, token, method, tampered), StatusCode::OK).await["error"]
                .is_object()
        );
        for _ in 0..2 {
            let item = response(
                legacy(client, url, token, method, params.clone()),
                StatusCode::OK,
            )
            .await;
            if kind == "resource" {
                assert_eq!(
                    item["result"]["contents"][0]["text"], "Report data",
                    "{item}"
                );
            } else {
                assert_eq!(
                    item["result"]["messages"][0]["content"]["text"], "Summarize",
                    "{item}"
                );
            }
        }
    }
    let call = Uuid::new_v4();
    assert_eq!(
        response(invoke(call, json!(true)), StatusCode::OK).await["result"]["isError"],
        true
    );
    for _ in 0..2 {
        let reply = response(invoke(call, json!("once")), StatusCode::OK).await;
        assert_eq!(
            reply["result"]["content"][0]["text"], "confirmed",
            "{reply}"
        );
        assert!(reply["result"].get("_meta").is_none());
    }
    assert_eq!(
        response(invoke(call, json!("forged")), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let switch = "UPDATE public.services SET mcp_config=mcp_config||$2::jsonb WHERE id=$1";
    let oauth_url = format!("http://{address}/rpc");
    sqlx::query(switch)
        .bind(service)
        .bind(json!({"type":"http","url":oauth_url,"auth":{"type":"oauth"}}))
        .execute(pool)
        .await?;
    let binding = hex::encode(Sha256::digest(
        format!("{agent}:{service}:{oauth_url}").as_bytes(),
    ));
    let save="INSERT INTO public.connection_oauth(connection_id,\"grant\",calendar_grant) VALUES($1,$2,'synthetic-calendar')
       ON CONFLICT(connection_id) DO UPDATE SET \"grant\"=EXCLUDED.\"grant\"";
    for (proof, credential, available) in [
        ("wrong", "synthetic-upstream", false),
        (binding.as_str(), "synthetic-rejected", false),
        (binding.as_str(), "synthetic-upstream", true),
    ] {
        let sealed=key.encrypt(&json!({"binding":proof,"server_url":oauth_url,"purpose":"mcp","token":{"access_token":credential,"token_type":"Bearer"}}).to_string());
        sqlx::query(save)
            .bind(connection)
            .bind(&sealed)
            .execute(pool)
            .await?;
        let offered = response(list(), StatusCode::OK).await;
        assert_eq!(offered.to_string().contains(&name), available);
        let (stored, other): (String, String) = sqlx::query_as(
            "SELECT \"grant\",calendar_grant FROM public.connection_oauth WHERE connection_id=$1",
        )
        .bind(connection)
        .fetch_one(pool)
        .await?;
        assert_eq!(other, "synthetic-calendar");
        if credential == "synthetic-rejected" {
            let clear: Value = serde_json::from_str(&key.decrypt(&stored).unwrap()).unwrap();
            assert!(clear["token"].is_null());
        } else {
            assert_eq!(stored, sealed)
        }
    }
    let expired=key.encrypt(&json!({"binding":binding,"server_url":oauth_url,"purpose":"mcp",
        "token_endpoint":format!("http://{address}/token"),"client":{"client_id":"synthetic"},
        "token_expires_at":0,"token":{"access_token":"expired","token_type":"Bearer","refresh_token":"prior"}}).to_string());
    sqlx::query(save)
        .bind(connection)
        .bind(&expired)
        .execute(pool)
        .await?;
    let mut db = pool.acquire().await?;
    let (expired_lease, _) = crate::app::connection::mcp_oauth::load(
        &mut db, key, connection, agent, service, &oauth_url,
    ).await?.unwrap();
    drop(db);
    // Both clients get native tools while the provider holds its response.
    let (a, b, ()) = tokio::join!(
        response(list(), StatusCode::OK),
        response(list(), StatusCode::OK),
        entered.cancelled(),
    );
    for partial in [a, b] {
        assert!(!partial["result"]["tools"].as_array().unwrap().is_empty());
        assert!(!partial.to_string().contains(&name));
    }
    assert_eq!(rotations.load(Ordering::SeqCst), 1);
    release.cancel();
    // A competing refresher observes the committed rotation and must not
    // submit the original refresh token a second time.
    assert!(expired_lease.refresh(pool, key).await.is_some());
    let (a, b) = tokio::join!(
        response(list(), StatusCode::OK),
        response(list(), StatusCode::OK)
    );
    assert!(a.to_string().contains(&name) && b.to_string().contains(&name));
    assert_eq!(rotations.load(Ordering::SeqCst), 1);
    let sealed: String =
        sqlx::query_scalar("SELECT \"grant\" FROM public.connection_oauth WHERE connection_id=$1")
            .bind(connection)
            .fetch_one(pool)
            .await?;
    let stored: Value = serde_json::from_str(&key.decrypt(&sealed).unwrap()).unwrap();
    assert_eq!(stored["token"]["refresh_token"], "rotated");
    sqlx::query(save).bind(connection).bind(&expired).execute(pool).await?;
    let mut db = pool.acquire().await?;
    let (lease, _) = crate::app::connection::mcp_oauth::load(
        &mut db, key, connection, agent, service, &oauth_url,
    ).await?.unwrap();
    drop(db);
    assert!(lease.refresh(pool, key).await.is_none());
    assert_eq!(rotations.load(Ordering::SeqCst), 2);
    let revoked: bool = sqlx::query_scalar(
        r#"SELECT "grant" IS NULL AND calendar_grant='synthetic-calendar'
           FROM public.connection_oauth WHERE connection_id=$1"#,
    ).bind(connection).fetch_one(pool).await?;
    assert!(revoked, "A late token response restored a revoked grant");
    sqlx::query(switch)
        .bind(service)
        .bind(json!({"type":"sse","url":format!("http://{address}/sse"),"auth":{"type":"bearer","token_static":"synthetic-upstream"}}))
        .execute(pool)
        .await?;
    let legacy_reply = response(invoke(Uuid::new_v4(), json!("legacy")), StatusCode::OK).await;
    assert_eq!(
        legacy_reply["result"]["content"][0]["text"], "legacy-confirmed",
        "{legacy_reply}"
    );
    sqlx::query(switch)
        .bind(service)
        .bind(json!({"type":"http","url":format!("http://{address}/rpc")}))
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'write',true,'ask')").bind(connection).execute(pool).await?;
    let request = |label: &str, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":{"label":label},"_meta":meta}),
        )
    };
    for (label, approved, remember) in [
        ("decline", false, false),
        ("disable", false, true),
        ("grant", true, true),
    ] {
        let proposal = response(request(label, json!({})), StatusCode::OK).await;
        let meta = &proposal["result"]["_meta"];
        let control = &meta["galaris.authorization/v1"];
        assert_eq!(control["status"], "pending", "{proposal}");
        let id = control["request_id"].as_str().unwrap();
        let questions = response(
            client
                .get(format!("{approvals}?agent_id={agent}"))
                .bearer_auth(session),
            StatusCode::OK,
        )
        .await;
        assert_eq!(questions["items"][0]["id"], id, "{questions}");
        assert!(!questions.to_string().contains("synthetic-upstream"));
        if approved {
            sqlx::query("UPDATE public.connection_params SET param_value='changed' WHERE connection_id=$1 AND param_name='workspace'").bind(connection).execute(pool).await?;
            assert!(
                !client
                    .post(format!("{approvals}/{id}/answer"))
                    .bearer_auth(session)
                    .json(&json!({"approved":true}))
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
            sqlx::query("UPDATE public.connection_params SET param_value='blue' WHERE connection_id=$1 AND param_name='workspace'").bind(connection).execute(pool).await?;
        }
        let reply = response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":approved,"remember":remember})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(reply["accepted"], true);
        assert_eq!(
            response(request("changed", meta.clone()), StatusCode::OK).await["result"]["isError"],
            true
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        for _ in 0..2 {
            let reply = response(request(label, meta.clone()), StatusCode::OK).await;
            assert_eq!(reply["result"]["isError"], !approved, "{reply}");
        }
        if !approved && remember {
            assert!(
                !response(list(), StatusCode::OK)
                    .await
                    .to_string()
                    .contains(&name)
            );
            sqlx::query(
                "UPDATE public.connection_function_state SET state='ask',enabled=true
                WHERE connection_id=$1 AND function_name='write' AND state='disabled'",
            )
            .bind(connection)
            .execute(pool)
            .await?;
        } else if !approved {
            let refused = response(request(label, json!({})), StatusCode::OK).await;
            assert_eq!(
                refused["result"]["_meta"]["galaris.authorization/v1"]["status"],
                "closed"
            );
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // The local rule set by the reviewer now covers a new operation.
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT enabled AND state='enabled' FROM connection_function_state
         WHERE connection_id=$1 AND function_name='write' AND capability_kind='tool'",
        )
        .bind(connection)
        .fetch_one(pool)
        .await?
    );
    let uncertain = Uuid::new_v4();
    for _ in 0..2 {
        assert_eq!(
            response(invoke(uncertain, json!("interrupt")), StatusCode::OK).await["result"]["isError"],
            true
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let denied = response(invoke(Uuid::new_v4(), json!("revoke")), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(!denied.to_string().contains("confirmed"));
    assert!(
        !response(list(), StatusCode::OK)
            .await
            .to_string()
            .contains(&name)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    let statuses: Vec<String> = sqlx::query_scalar(
        "DELETE FROM public.service_action_authorizations WHERE connection_id=$1 RETURNING status",
    )
    .bind(connection)
    .fetch_all(pool)
    .await?;
    assert_eq!(statuses.len(), 12);
    assert_eq!(
        statuses
            .iter()
            .filter(|s| s.as_str() == "completed")
            .count(),
        8
    );
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(service)
        .execute(pool)
        .await?;
    server.abort();
    Ok(())
}

fn events() -> Router {
    use axum::{body::Body, routing::get};
    use tokio::sync::{Mutex, mpsc};
    type Sender = Arc<Mutex<Option<mpsc::Sender<String>>>>;
    async fn connect(State(session): State<Sender>, headers: HeaderMap) -> Response {
        assert_eq!(headers["authorization"], "Bearer synthetic-upstream");
        let (sender, receiver) = mpsc::channel(10);
        sender
            .send("event: endpoint\ndata: /message?session=test\n\n".into())
            .await
            .unwrap();
        *session.lock().await = Some(sender);
        let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
            receiver
                .recv()
                .await
                .map(|frame| (Ok::<_, std::convert::Infallible>(frame), receiver))
        });
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from_stream(stream),
        )
            .into_response()
    }
    async fn send(
        State(session): State<Sender>,
        headers: HeaderMap,
        Json(data): Json<Value>,
    ) -> StatusCode {
        assert_eq!(headers["authorization"], "Bearer synthetic-upstream");
        let result = match data["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}}}),
            "notifications/initialized" => return StatusCode::ACCEPTED,
            "tools/list" => {
                json!({"tools":[{"name":"write","inputSchema":{"type":"object","properties":{"label":{"type":"string"}}}}]})
            }
            "tools/call" => {
                assert_eq!(data["params"]["arguments"]["label"], "legacy");
                json!({"content":[{"type":"text","text":"legacy-confirmed"}]})
            }
            _ => panic!(),
        };
        let frame = json!({"jsonrpc":"2.0","id":data["id"],"result":result});
        session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .send(format!("event: message\ndata: {frame}\n\n"))
            .await
            .unwrap();
        StatusCode::ACCEPTED
    }
    Router::new()
        .route("/sse", get(connect))
        .route("/message", post(send))
        .with_state(Arc::new(Mutex::new(None)))
}
