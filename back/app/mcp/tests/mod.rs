use std::{path::Path, time::Duration};

use axum::http::{StatusCode, header};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{documentation::Sources, routes, transport::routes_with_sources};
use crate::core::http::AppState;

mod administration;
#[cfg(target_os = "linux")]
pub(crate) mod file_search;
mod contact;
mod documentation_navigation;
mod external;
mod runtime;
mod service_connection_list;
mod service_get;
mod service_list;

const APP_ORIGIN: &str = "https://galaris.example.invalid";
const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";

pub(crate) async fn exercise_archive_read(
    state: &AppState, agent: i32, image: &str, audio: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let pool = &state.pool;
    let code: String = sqlx::query_scalar("SELECT code FROM agents WHERE id=$1")
        .bind(agent).fetch_one(pool).await?;
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
        VALUES($1,'synthetic',$2,true,false)")
        .bind(agent).bind(hex::encode(Sha256::digest(token.as_bytes()))).execute(pool).await?;
    let (client, base, server) = listener_with_encryption(pool.clone(), None, state.encryption.clone()).await;
    let url = format!("{base}/{code}");
    let read = async |uri: &str| {
        let request = legacy(&client, &url, &token, "tools/call",
            json!({"name":"file_read","arguments":{"uri":uri}}));
        response(request, StatusCode::OK).await
    };
    assert_eq!(read(image).await["result"]["isError"], true);
    sqlx::query("INSERT INTO services(code,label,description,connection_schema)
        VALUES('file_sharing','File Share','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    sqlx::query("INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='file_sharing'").bind(agent).execute(pool).await?;
    let info = legacy(&client, &url, &token, "tools/call",
        json!({"name":"file_info","arguments":{"uri":audio}}));
    let reply = response(info, StatusCode::OK).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let metadata: Value = serde_json::from_str(reply["result"]["structuredContent"]["result"].as_str().unwrap())?;
    assert_eq!(metadata["name"], "Note.ogg");
    assert_eq!(metadata["media_type"], "audio/ogg");
    assert_eq!(metadata["size"], 20);
    assert!(metadata.get("content").is_none());
    let reply = read(image).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let file: Value = serde_json::from_str(reply["result"]["structuredContent"]["result"].as_str().unwrap())?;
    assert_eq!(file["uri"], image);
    assert_eq!(file["encoding"], "base64");
    assert_eq!(file["content"], "ZGlhZ3JhbSBkYXRh");
    assert_eq!(file["total"], 12);
    for unavailable in [&image.replace("group:", "direct:"), audio] {
        let reply = read(unavailable).await;
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"].get("structuredContent").is_none());
    }
    server.abort();
    Ok(())
}

async fn listener(
    pool: PgPool,
    sources: Option<Sources>,
) -> (Client, String, tokio::task::JoinHandle<()>) {
    listener_with_encryption(pool, sources, None).await
}

async fn listener_with_encryption(
    pool: PgPool,
    sources: Option<Sources>,
    encryption: Option<std::sync::Arc<crate::core::crypto::Encryption>>,
) -> (Client, String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    crate::subscribe_agent_events();
    let base = format!("http://{}/api/mcp", listener.local_addr().unwrap());
    let app = sources.map_or_else(
        || routes(APP_ORIGIN, crate::app::documentation::Snapshots::new(false)),
        |sources| routes_with_sources(APP_ORIGIN, sources),
    );
    let app = app
        .merge(crate::app::services::authorization_read_router::routes())
        .merge(crate::app::agent::management_read::routes())
        .merge(crate::app::mcp::tokens::routes())
        .merge(crate::app::messenger::mail::routes())
        .with_state(AppState {
            pool,
            encryption,
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    (client, base, server)
}

fn legacy(client: &Client, url: &str, token: &str, method: &str, params: Value) -> RequestBuilder {
    client
        .post(url)
        .bearer_auth(token)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("MCP-Protocol-Version", LEGACY)
        .json(&json!({"jsonrpc": "2.0", "id": 41, "method": method, "params": params}))
}

fn modern(
    client: &Client,
    url: &str,
    token: &str,
    method: &str,
    mut params: Value,
) -> RequestBuilder {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": {"name": "Synthetic client", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let mut request = client
        .post(url)
        .bearer_auth(token)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("MCP-Protocol-Version", MODERN)
        .header("Mcp-Method", method);
    if let Some(name) = params["name"].as_str() {
        request = request.header("Mcp-Name", name);
    }
    request.json(&json!({"jsonrpc": "2.0", "id": "request-42", "method": method, "params": params}))
}

pub(crate) async fn response(request: RequestBuilder, status: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let actual = response.status();
    let sse = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    let text = response.text().await.unwrap();
    assert_eq!(actual, status, "{text}");
    if sse {
        return serde_json::from_str(
            text.strip_prefix("event: message\r\ndata: ")
                .unwrap()
                .strip_suffix("\r\n\r\n")
                .unwrap(),
        )
        .unwrap();
    }
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn mcp_origin_and_capability_rejection_precede_database_lookup() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgresql://not-used@127.0.0.1:1/not-used")
        .unwrap();
    let (client, base, server) = listener(pool, None).await;
    let url = format!("{base}/synthetic-agent");
    let wrong_origin = client
        .get(&url)
        .header(header::ORIGIN, "https://other.example.invalid");
    assert_eq!(
        wrong_origin.send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let missing = client.get(&url).header(header::ACCEPT_LANGUAGE, "fr");
    assert_eq!(
        response(missing, StatusCode::UNAUTHORIZED).await,
        json!({"detail":"Jeton MCP requis"})
    );
    for authorization in ["Basic not-a-capability", "Bearer", "Bearer extra invalid"] {
        let response = client
            .get(&url)
            .header(header::ORIGIN, APP_ORIGIN)
            .header(header::AUTHORIZATION, authorization)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
    server.abort();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL initialized by Rust DbAdmin"]
async fn postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    Box::pin(authorized_reads_journey()).await
}

async fn authorized_reads_journey() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    assert_eq!(database, "rust_test");
    let tag = Uuid::new_v4().simple().to_string();
    let team_name = format!("MCP fixtures {tag}");
    let code = format!("mcp-fixture-{tag}");
    let other_code = format!("mcp-other-{tag}");
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    let hidden = format!("synthetic-{}", Uuid::new_v4().simple());
    let other_token = format!("synthetic-{}", Uuid::new_v4().simple());

    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
        VALUES ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let manager: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
        VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("{tag}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender)
        VALUES ('Fixture', 'N') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut agents = Vec::new();
    for code in [&code, &other_code] {
        agents.push(
            sqlx::query_scalar::<_, i32>(
                "INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
             VALUES ($1,$2,$3,'Fixture','MCP') RETURNING id",
            )
            .bind(code)
            .bind(manager)
            .bind(title)
            .fetch_one(&mut *tx)
            .await?,
        );
    }
    let agent = agents[0];
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id, agent_id, active)
        SELECT id, $1, true FROM public.services WHERE code = 'agent' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let team: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups (name, description)
        VALUES ($1, 'Synthetic public directory entry') RETURNING id",
    )
    .bind(&team_name)
    .fetch_one(&mut *tx)
    .await?;
    let mut token_ids = Vec::new();
    for (agent, secret, hidden) in [
        (agent, &token, false),
        (agent, &hidden, true),
        (agents[1], &other_token, false),
    ] {
        token_ids.push(sqlx::query_scalar::<_, i32>(
            "INSERT INTO public.agent_mcp_tokens (agent_id, token_encrypted, token_hash, enabled, hidden)
             VALUES ($1, 'synthetic-unused-for-verification', $2, true, $3) RETURNING id")
            .bind(agent).bind(hex::encode(Sha256::digest(secret.as_bytes()))).bind(hidden)
            .fetch_one(&mut *tx).await?);
    }
    tx.commit().await?;

    let source_root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/fixtures/documentation");
    let (client, base, server) =
        listener(pool.clone(), Some(Sources::fixture(source_root.clone()))).await;
    let url = format!("{base}/{code}");
    let no_params = || json!({});
    let list = || modern(&client, &url, &token, "tools/list", no_params());
    let call = || {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({
                "name": "team_list", "arguments": {"search": &tag, "legacy_filter": "synthetic-ignored-value"}
            }),
        )
    };
    let agents_call = |arguments: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":"agent_list","arguments":arguments}),
        )
    };

    let discovery = response(
        modern(&client, &url, &token, "server/discover", no_params())
            .header(header::ORIGIN, APP_ORIGIN),
        StatusCode::OK,
    )
    .await;
    assert_eq!(discovery["id"], "request-42");
    assert_eq!(discovery["result"]["supportedVersions"][0], MODERN);
    assert_eq!(discovery["result"]["capabilities"]["tools"], json!({}));
    assert_eq!(
        discovery["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        format!("Galaris — Agent {agent}")
    );
    let ping = legacy(&client, &url, &token, "ping", json!({}))
        .send()
        .await?;
    assert!(
        ping.headers()[header::CONTENT_TYPE]
            .as_bytes()
            .starts_with(b"text/event-stream")
    );
    let frame = ping.text().await?;
    assert_eq!(frame.lines().filter(|l| l.starts_with("data:")).count(), 1);
    for accept in [
        "application/json",
        "application/*",
        "*/*, text/event-stream;q=0",
    ] {
        let reply = client
            .post(&url)
            .bearer_auth(&token)
            .header(header::ACCEPT, accept)
            .json(&json!({"jsonrpc":"2.0","id":u64::MAX,"method":"ping"}))
            .send()
            .await?;
        assert_eq!(reply.status(), StatusCode::OK);
        let body: Value = reply.json().await?;
        assert_eq!(body["id"], u64::MAX);
        assert!(body["result"].is_object());
        assert!(body["result"].get("resultType").is_none());
    }
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header(header::ACCEPT, "image/png")
            .json(&json!({"jsonrpc":"2.0","id":"bad","method":"ping"}))
            .send()
            .await?
            .status(),
        StatusCode::NOT_ACCEPTABLE
    );
    let initialized = response(
        legacy(&client, &url, &token, "initialize", json!({
            "protocolVersion": LEGACY, "clientInfo": {"name": "Synthetic legacy", "version": "1"}, "capabilities": {}
        })), StatusCode::OK,
    ).await;
    assert_eq!(initialized["result"]["protocolVersion"], LEGACY);
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .json(&json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))
            .send()
            .await?
            .status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        client.get(&url).bearer_auth(&token).send().await?.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        client
            .delete(&url)
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        list()
            .header(header::ORIGIN, "https://other.example.invalid")
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        modern(
            &client,
            &format!("{base}/{other_code}"),
            &token,
            "tools/list",
            no_params()
        )
        .send()
        .await?
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        modern(&client, &url, &hidden, "tools/list", no_params())
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        list()
            .header("X-Galaris-Run-Context", "synthetic-context")
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        response(
            call().header("Mcp-Name", "another_tool"),
            StatusCode::BAD_REQUEST
        )
        .await["error"]["code"],
        -32020
    );

    let listing = response(list(), StatusCode::OK).await;
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 4);
    assert_eq!(listing["result"]["tools"][0]["name"], "team_list");
    assert_eq!(listing["result"]["tools"][1]["name"], "agent_list");
    let profile = || {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":"agent_get","arguments":{"agent_id":agents[1]}}),
        )
    };
    let members = || {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":"team_members","arguments":{"team_id":team}}),
        )
    };
    let info = response(profile().header("accept-language", "fr"), StatusCode::OK).await;
    let professional: Value = serde_json::from_str(
        info["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(professional["agent_id"], agents[1]);
    assert!(
        professional["profile"]
            .as_str()
            .unwrap()
            .contains("Nom : Fixture MCP")
    );
    assert_eq!(
        response(members(), StatusCode::OK).await["result"]["isError"],
        false
    );
    // Two discoveries on the same transaction must see its own policy writes.
    // The other agent shares the manager but has no Agent Service account.
    let visible = |agent_id, token_id| super::principal::Principal {
        agent_id,
        token_id,
        internal_driver: true,
        managed: false,
        task: None,
        french: false,
    };
    let caller = visible(agent, token_ids[0]);
    let peer = visible(agents[1], token_ids[2]);
    let offers = |tools: &[Value], name: &str| tools.iter().any(|tool| tool["name"] == name);
    let mut tx = pool.begin().await?;
    let before = Box::pin(super::tools::list(&mut tx, &caller, None)).await.unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'agent_get',true,'ask'),($1,'team_members',false,'disabled')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    let after = Box::pin(super::tools::list(&mut tx, &caller, None)).await.unwrap();
    for name in ["agent_get", "team_members"] {
        assert!(offers(&before, name), "{name}");
        assert!(!offers(&after, name), "{name}");
    }
    assert!(offers(&after, "team_list"));
    let other = Box::pin(super::tools::list(&mut tx, &peer, None)).await.unwrap();
    assert!(!offers(&other, "team_list"));
    tx.commit().await?;
    assert_eq!(
        response(list(), StatusCode::OK).await["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        response(profile(), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(
        response(members(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name IN ('agent_get','team_members')")
        .bind(connection).execute(&pool).await?;
    assert_eq!(
        listing["result"]["tools"][0]["annotations"]["readOnlyHint"],
        true
    );
    assert_eq!(
        response(
            legacy(&client, &url, &token, "tools/list", no_params()),
            StatusCode::OK
        )
        .await["result"]["tools"][0]["name"],
        "team_list"
    );
    let result = response(call(), StatusCode::OK).await;
    assert_eq!(result["result"]["isError"], false);
    let page: Value = serde_json::from_str(
        result["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(page["count"], 1);
    assert_eq!(page["items"][0]["name"], team_name);
    assert_eq!(page["items"][0]["id"], team);
    assert_eq!(
        result["result"]["_meta"]["galaris.tool-arguments/v1"]["ignored_parameters"],
        json!(["legacy_filter"])
    );
    let warning: Value =
        serde_json::from_str(result["result"]["content"][1]["text"].as_str().unwrap())?;
    assert_eq!(
        warning,
        result["result"]["_meta"]["galaris.tool-arguments/v1"]
    );
    assert!(!result.to_string().contains("synthetic-ignored-value"));
    let invalid = response(
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({
                "name": "team_list", "arguments": {"limit": -1}
            }),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(invalid["result"]["isError"], true);
    assert!(invalid["result"].get("structuredContent").is_none());
    let advice: Value =
        serde_json::from_str(invalid["result"]["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(
        advice["available_parameters"],
        json!(["limit", "offset", "search"])
    );
    assert_eq!(advice["required_parameters"], json!([]));
    let corrected = response(
        modern(
            &client, &url, &token, "tools/call",
            json!({"name":"team_list","arguments":{"limit":"1","offset":"0","search":&tag}}),
        ),
        StatusCode::OK,
    ).await;
    assert_eq!(corrected["result"]["isError"], false, "{corrected}");
    let corrected: Value = serde_json::from_str(
        corrected["result"]["structuredContent"]["result"].as_str().unwrap(),
    )?;
    assert_eq!(corrected["items"][0]["id"], team);
    assert_eq!(corrected["limit"], 1);
    assert!(advice["instruction"].as_str().is_some_and(|hint|
        hint.contains("limit") && hint.contains("1") && !hint.contains("500")), "{advice}");
    let ambiguous = response(
        legacy(&client, &url, &token, "tools/call",
            json!({"name":"team_list","arguments":{"limit":"1.5 private input"}})),
        StatusCode::OK,
    ).await;
    assert_eq!(ambiguous["result"]["isError"], true);
    assert!(!ambiguous.to_string().contains("private input"));
    let hint = ambiguous["result"]["content"][0]["text"].as_str().unwrap();
    assert!(hint.contains("integer") && hint.contains("limit"), "{hint}");

    // The existing Agent Service account authorizes a compact directory, not
    // a management profile or credentials. Team filters intersect live rows.
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(agents[1])
        .bind(team)
        .execute(&pool)
        .await?;
    Box::pin(administration::exercise(
        &pool, &client, &url, &token, agent, agents[1], manager, team, connection,
    ))
    .await?;
    let agent_args =
        json!({"limit":501, "team_id":team, "team_name":format!(" {} ",team_name.to_lowercase())});
    let agent_page = || agents_call(agent_args.clone());
    let decode_agents = |reply: Value| {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let payload = reply["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap();
        assert_eq!(reply["result"]["content"][0]["text"], payload);
        serde_json::from_str::<Value>(payload).unwrap()
    };
    let agents_page = decode_agents(response(agent_page(), StatusCode::OK).await);
    assert_eq!(
        agents_page["items"],
        json!([{
            "id":agents[1],"agent_id":agents[1],"code":other_code,"name":"Fixture MCP","job_title":"",
            "resource_uri":format!("galaris://agent/{}",agents[1]),"avatar_uri":null,
        }])
    );
    assert_eq!(agents_page["next_offset"], Value::Null);
    assert_eq!(
        decode_agents(
            response(
                agents_call(json!({"team_id":team,"team_name":"Different team"})),
                StatusCode::OK
            )
            .await
        )["items"],
        json!([])
    );
    let invalid_agents = response(agents_call(json!({"limit":0})), StatusCode::OK).await;
    assert_eq!(invalid_agents["result"]["isError"], true);
    assert!(invalid_agents["result"].get("structuredContent").is_none());
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(agents[1])
        .execute(&pool)
        .await?;
    assert_eq!(
        decode_agents(response(agent_page(), StatusCode::OK).await)["items"],
        json!([])
    );
    sqlx::query("UPDATE public.agents SET deleted_at=NULL WHERE id=$1")
        .bind(agents[1])
        .execute(&pool)
        .await?;

    for mode in ["ask", "disabled"] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
            VALUES ($1, 'team_list', true, $2)
            ON CONFLICT (connection_id,capability_kind,function_name) DO UPDATE SET state = EXCLUDED.state")
            .bind(connection).bind(mode).execute(&pool).await?;
        let visible = response(list(), StatusCode::OK).await;
        assert_eq!(visible["result"]["tools"].as_array().unwrap().len(), 3);
        assert_eq!(visible["result"]["tools"][0]["name"], "agent_list");
        assert_eq!(
            decode_agents(response(agent_page(), StatusCode::OK).await),
            agents_page
        );
        let denied = response(call(), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true);
        assert!(denied["result"].get("structuredContent").is_none());
    }
    sqlx::query(
        "UPDATE public.connection_function_state SET state='enabled' WHERE connection_id=$1",
    )
    .bind(connection)
    .execute(&pool)
    .await?;
    assert_eq!(
        response(call(), StatusCode::OK).await["result"]["isError"],
        false
    );
    for mode in ["ask", "disabled"] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
            VALUES ($1,'agent_list',true,$2)
            ON CONFLICT (connection_id,capability_kind,function_name) DO UPDATE SET state=EXCLUDED.state")
            .bind(connection).bind(mode).execute(&pool).await?;
        let visible = response(list(), StatusCode::OK).await;
        assert_eq!(visible["result"]["tools"].as_array().unwrap().len(), 3);
        assert_eq!(visible["result"]["tools"][0]["name"], "team_list");
        let denied = response(agent_page(), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true);
        assert!(denied["result"].get("structuredContent").is_none());
    }
    sqlx::query(
        "DELETE FROM public.connection_function_state
        WHERE connection_id=$1 AND capability_kind='tool' AND function_name='agent_list'",
    )
    .bind(connection)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    assert_eq!(
        response(list(), StatusCode::OK).await["result"]["tools"],
        json!([])
    );
    assert_eq!(
        response(call(), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(
        response(agent_page(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    assert_eq!(
        response(call(), StatusCode::OK).await["result"]["isError"],
        false
    );
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
        VALUES ('galaris', 'Galaris', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    let docs: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code='galaris' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let catalogue = || {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({
                "name": "documentation_catalog", "arguments": {}
            }),
        )
    };
    let search = || {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({
                "name": "documentation_search", "arguments": {"query":"station Arcturus", "language":"fr"}
            }),
        )
    };
    let names = |value: Value| {
        value["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let original_profile: Option<String> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='llm_profile_id'")
            .fetch_one(&pool)
            .await?;
    set_documentation_profile(&pool, None).await?;
    assert_eq!(
        names(response(list(), StatusCode::OK).await),
        [
            "team_list",
            "agent_list",
            "team_members",
            "agent_get",
            "documentation_catalog",
            "documentation_search"
        ]
    );
    let result = response(catalogue(), StatusCode::OK).await;
    assert_eq!(result["result"]["isError"], false);
    let product: Value = serde_json::from_str(
        result["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(product["pages"], 1);
    assert_eq!(
        product["entrypoints"],
        json!(["galaris://documentation/docs/fr/README.md"])
    );
    assert_eq!(product["read_access"], "documentation_catalog");
    let result = response(search(), StatusCode::OK).await;
    assert_eq!(result["result"]["isError"], false);
    let matches: Value = serde_json::from_str(
        result["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(matches["corpus_revision"], product["corpus_revision"]);
    assert_eq!(matches["mode"], "lexical");
    assert_eq!(matches["degradation_reason"], "no_vector_model");
    assert_eq!(matches["hits"][0]["uri"], product["entrypoints"][0]);
    assert!(
        matches["hits"][0]["excerpt"]
            .as_str()
            .unwrap()
            .contains("Arcturus")
    );

    assert_hybrid_documentation(&pool, &source_root, &tag, docs, &client, &url, &token).await?;
    set_documentation_profile(&pool, original_profile.as_deref()).await?;

    let hit = &matches["hits"][0];
    let read = |arguments: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name": "file_read", "arguments": arguments}),
        )
    };
    let read_hit = || read(json!({"uri": hit["uri"], "offset": hit["offset"], "max_chars": 32}));
    let denied = response(read_hit(), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"].get("structuredContent").is_none());
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('file_sharing', 'File Share', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    let files: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code='file_sharing' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let visible = response(list(), StatusCode::OK).await;
    let file_read = visible["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "file_read")
        .unwrap();
    assert_eq!(file_read["inputSchema"]["required"], json!(["uri"]));
    assert_eq!(
        file_read["inputSchema"]["properties"]["max_chars"]["default"],
        20_000
    );
    assert_eq!(file_read["annotations"]["readOnlyHint"], true);

    let read_page = |result: Value| {
        assert_eq!(result["result"]["isError"], false, "{result}");
        let text = result["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap();
        assert_eq!(result["result"]["content"][0]["text"], text);
        serde_json::from_str::<Value>(text).unwrap()
    };
    let first = read_page(response(read_hit(), StatusCode::OK).await);
    assert_eq!(first["uri"], hit["uri"]);
    assert_eq!(first["checksum"], hit["checksum"]);
    assert_eq!(first["corpus_revision"], matches["corpus_revision"]);
    assert_eq!(first["offset_unit"], "character");
    assert_eq!(first["encoding"], "utf-8");
    assert_eq!(first["media_type"], "text/markdown");
    assert_eq!(first["indexing_status"], "excluded");
    assert_eq!(first["start"], hit["offset"]);
    assert_eq!(first["end"], hit["offset"].as_u64().unwrap() + 32);
    assert_eq!(first["next_offset"], first["end"]);
    assert_eq!(first["content"].as_str().unwrap().chars().count(), 32);
    let second = read_page(
        response(
            read(json!({"uri": first["uri"], "offset": first["next_offset"]})),
            StatusCode::OK,
        )
        .await,
    );
    assert_eq!(second["start"], first["next_offset"]);
    assert_eq!(second["end"], first["total"]);
    assert!(second.get("next_offset").is_none());
    let expected = include_str!("../../../tests/backend/fixtures/documentation/docs/fr/README.md")
        .chars()
        .skip(first["start"].as_u64().unwrap() as usize)
        .collect::<String>();
    let actual = format!(
        "{}{}",
        first["content"].as_str().unwrap(),
        second["content"].as_str().unwrap()
    );
    assert!(actual.contains('🪐'));
    assert_eq!(actual, expected);

    for uri in [
        "galaris://documentation/",
        "galaris://documentation/docs/fr/synthetic-missing.md",
        "galaris://processes/runs/synthetic-example",
        "file://unavailable/synthetic.md",
    ] {
        let denied = response(read(json!({"uri": uri})), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true);
        assert!(denied["result"].get("structuredContent").is_none());
    }

    for (capability, mode) in [
        ("documentation_search", "disabled"),
        ("documentation_catalog", "ask"),
    ] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
            VALUES ($1, $2, true, $3)
            ON CONFLICT (connection_id,capability_kind,function_name) DO UPDATE SET state = EXCLUDED.state")
            .bind(docs).bind(capability).bind(mode).execute(&pool).await?;
        let visible = names(response(list(), StatusCode::OK).await);
        assert!(!visible.iter().any(|name| name == "documentation_search"));
        let catalogue_still_allowed = capability == "documentation_search";
        assert_eq!(
            visible.iter().any(|name| name == "documentation_catalog"),
            catalogue_still_allowed
        );
        // Denying documentation never revokes the distinct Agent resource read.
        assert!(visible.iter().any(|name| name == "file_read"));
        assert_eq!(
            response(catalogue(), StatusCode::OK).await["result"]["isError"],
            !catalogue_still_allowed
        );
        let denied = response(search(), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true);
        assert!(denied["result"].get("structuredContent").is_none());
        let read_after_change = response(read_hit(), StatusCode::OK).await;
        assert_eq!(
            read_after_change["result"]["isError"],
            !catalogue_still_allowed
        );
        assert_eq!(
            read_after_change["result"]
                .get("structuredContent")
                .is_some(),
            catalogue_still_allowed
        );
        sqlx::query(
            "UPDATE public.connection_function_state SET state='enabled'
            WHERE connection_id=$1 AND capability_kind='tool' AND function_name=$2",
        )
        .bind(docs)
        .bind(capability)
        .execute(&pool)
        .await?;
        assert_eq!(
            response(search(), StatusCode::OK).await["result"]["isError"],
            false
        );
    }

    for state in ["ask", "disabled"] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
            VALUES ($1, 'file_read', true, $2)
            ON CONFLICT (connection_id,capability_kind,function_name) DO UPDATE SET state = EXCLUDED.state")
            .bind(files).bind(state).execute(&pool).await?;
        assert!(
            !names(response(list(), StatusCode::OK).await)
                .iter()
                .any(|name| name == "file_read")
        );
        let denied = response(read_hit(), StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true);
        assert!(denied["result"].get("structuredContent").is_none());
        assert_eq!(
            response(search(), StatusCode::OK).await["result"]["isError"],
            false
        );
    }
    sqlx::query(
        "UPDATE public.connection_function_state SET state='enabled'
        WHERE connection_id=$1 AND capability_kind='tool' AND function_name='file_read'",
    )
    .bind(files)
    .execute(&pool)
    .await?;
    assert_eq!(read_page(response(read_hit(), StatusCode::OK).await), first);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(files)
        .execute(&pool)
        .await?;
    assert!(
        !names(response(list(), StatusCode::OK).await)
            .iter()
            .any(|name| name == "file_read")
    );
    let denied = response(read_hit(), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"].get("structuredContent").is_none());
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(files)
        .execute(&pool)
        .await?;
    assert_eq!(read_page(response(read_hit(), StatusCode::OK).await), first);

    sqlx::query("UPDATE public.agent_mcp_tokens SET enabled=false WHERE id=$1")
        .bind(token_ids[0])
        .execute(&pool)
        .await?;
    assert_eq!(list().send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(call().send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        agent_page().send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(search().send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(read_hit().send().await?.status(), StatusCode::UNAUTHORIZED);
    server.abort();

    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM public.connections WHERE id=ANY($1)")
        .bind(&[connection, docs, files][..])
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)")
        .bind(&agents)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.agent_groups WHERE id=$1")
        .bind(team)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id=$1")
        .bind(manager)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn set_documentation_profile(
    pool: &PgPool,
    profile: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id'")
        .bind(profile)
        .execute(pool)
        .await?;
    Ok(())
}

async fn assert_hybrid_documentation(
    pool: &PgPool,
    source_root: &Path,
    tag: &str,
    connection: i32,
    client: &Client,
    url: &str,
    token: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{documentation, inference::configured_embeddings};
    use axum::{Json, Router, routing::post};
    use std::sync::Arc;
    use tokio::{sync::Notify, time::timeout};

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let provider_socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", provider_socket.local_addr()?);
    let (notify, resume) = (started.clone(), release.clone());
    let provider = Router::new().route(
        "/v1/embeddings",
        post(move |Json(body): Json<Value>| {
            let (notify, resume) = (notify.clone(), resume.clone());
            async move {
                assert_eq!(body["model"], "documentation-embedding-test");
                let input = body["input"].as_array().unwrap();
                if input[0] == "outage" {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":"private synthetic provider diagnostic"})),
                    );
                }
                if input[0] == "station delayed" || input[0] == "station delayed outage" {
                    notify.notify_one();
                    resume.notified().await;
                }
                if input[0] == "station delayed outage" {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":"private synthetic provider diagnostic"})),
                    );
                }
                let vectors = input
                    .iter()
                    .enumerate()
                    .map(|(index, text)| {
                        let vector =
                            if text.as_str().unwrap().contains("Arcturus") || input.len() == 1 {
                                [1.0, 0.0]
                            } else {
                                [0.0, 1.0]
                            };
                        json!({"index":index, "embedding":vector})
                    })
                    .collect::<Vec<_>>();
                (
                    StatusCode::OK,
                    Json(json!({"data":vectors,"model":"documentation-embedding-test"})),
                )
            }
        }),
    );
    let upstream =
        tokio::spawn(async move { axum::serve(provider_socket, provider).await.unwrap() });
    let code = format!("docs-{tag}");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,provider_type,base_url,api_key) VALUES($1,'openai_compatible',$2,'synthetic-docs-key') RETURNING id",
    ).bind(&code).bind(endpoint).fetch_one(pool).await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,'documentation-embedding-test','Synthetic model','embedding','[\"embedding\"]') RETURNING id",
    ).bind(provider).bind(&code).fetch_one(pool).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,vector_llm_id)
         VALUES($1,'Documentation fixture',now(),now(),$2) RETURNING id",
    )
    .bind(&code)
    .bind(model)
    .fetch_one(pool)
    .await?;
    set_documentation_profile(pool, Some(&profile.to_string())).await?;

    let mut db = pool.acquire().await?;
    let model = configured_embeddings::current(&mut db).await?.unwrap();
    let key = model.key();
    let corpus = documentation::load(Some(source_root))?;
    documentation::synchronize(&corpus, &mut db).await?;
    documentation::index_embeddings(&corpus, &key, 8, &mut db, |texts| async move {
        model
            .embed(None, texts)
            .await
            .map_err(|_| documentation::SearchError::Provider)
    })
    .await?;
    drop(db);

    let call = |query| {
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({
                "name":"documentation_search", "arguments":{"query":query,"language":"fr"}
            }),
        )
    };
    let hybrid = response(call("cosmos"), StatusCode::OK).await;
    let payload: Value = serde_json::from_str(
        hybrid["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(payload["mode"], "hybrid");
    assert_eq!(payload["degradation_reason"], Value::Null);
    assert_eq!(payload["indexed_passages"], payload["total_passages"]);
    assert_eq!(
        payload["hits"][0]["uri"],
        "galaris://documentation/docs/fr/README.md"
    );
    let fallback = response(call("outage"), StatusCode::OK).await;
    assert!(
        !fallback
            .to_string()
            .contains("private synthetic provider diagnostic")
    );
    let payload: Value = serde_json::from_str(
        fallback["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )?;
    assert_eq!(payload["mode"], "lexical");
    assert_eq!(
        payload["degradation_reason"],
        "semantic_provider_unavailable"
    );

    let pending = call("station delayed");
    let request = tokio::spawn(async move { response(pending, StatusCode::OK).await });
    timeout(Duration::from_secs(3), started.notified()).await?;
    timeout(
        Duration::from_secs(2),
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(connection)
            .execute(pool),
    )
    .await??;
    release.notify_one();
    let denied = request.await?;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"].get("structuredContent").is_none());
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    assert_typed_documentation_recheck(pool, source_root, connection, &started, &release).await?;
    upstream.abort();
    Ok(())
}

/// A future native caller shares this port without borrowing a token or the
/// generic MCP dispatcher. Unlike the preceding transport case, lose only
/// Search and let the delayed embedding fail, so fallback must also recheck it.
async fn assert_typed_documentation_recheck(
    pool: &PgPool,
    source_root: &Path,
    connection: i32,
    started: &tokio::sync::Notify,
    release: &tokio::sync::Notify,
) -> Result<(), Box<dyn std::error::Error>> {
    use super::documentation::{Error, Operation, ReadOutcome};
    use tokio::time::timeout;

    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM public.connections WHERE id=$1")
        .bind(connection)
        .fetch_one(pool)
        .await?;
    let sources = Sources::fixture(source_root.to_path_buf());
    let mut before = pool.begin().await?;
    let permit = Operation::Search.admit(&mut before, agent).await.unwrap();
    let outcome = permit
        .read(
            &sources,
            json!({"query":"station delayed outage","language":"fr"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .await
        .unwrap();
    let ReadOutcome::Search(plan) = outcome else {
        panic!("The configured VECTOR model was not selected")
    };
    let waiting = tokio::spawn(async move { plan.embed_after_commit(before, None).await });
    timeout(Duration::from_secs(3), started.notified()).await?;
    timeout(Duration::from_secs(2), async {
        let mut policy = pool.begin().await?;
        sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
                     VALUES($1,'documentation_search',false,'disabled')")
            .bind(connection).execute(&mut *policy).await?;
        policy.commit().await
    }).await??;
    release.notify_one();

    let embedded = waiting.await??;
    let mut after = pool.begin().await?;
    assert_eq!(
        embedded.finish(&mut after, agent).await.unwrap_err(),
        Error::Denied
    );
    let catalogue = Operation::Catalogue.admit(&mut after, agent).await.unwrap();
    let ReadOutcome::Complete(payload) = catalogue
        .read(&sources, serde_json::Map::new())
        .await
        .unwrap()
    else {
        panic!("Catalogue cannot request provider input")
    };
    let payload: Value = serde_json::from_str(&payload)?;
    assert_eq!(payload["pages"], 1);
    after.commit().await?;
    sqlx::query("DELETE FROM public.connection_function_state
                 WHERE connection_id=$1 AND capability_kind='tool' AND function_name='documentation_search'")
        .bind(connection).execute(pool).await?;
    Ok(())
}

pub(crate) async fn exercise_project(pool: &PgPool, agent: i32, connection: i32, project: i32) {
    let code: String = sqlx::query_scalar("SELECT code FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
    let token = format!("synthetic-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
         VALUES ($1,'unused',$2,true,false)",
    )
    .bind(agent)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    let (client, base, server) = listener(pool.clone(), None).await;
    let url = format!("{base}/{code}");
    let call = |name: &str, arguments: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
    };
    let list = modern(&client, &url, &token, "tools/list", json!({}));
    let discovery = response(list, StatusCode::OK).await;
    let tools = discovery["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "project_get"));
    assert!(!tools.iter().any(|t| t["name"] == "project_create"));
    let input = json!({"project_id":project,"title":"Native synthetic task","event_id":Uuid::new_v4()});
    let denied = response(call("project_create", input.clone()), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
         VALUES ($1,'project_create',true,'enabled')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    let missing_key = response(
        call("project_create", json!({"project_id":project,"title":"Untracked"})),
        StatusCode::OK,
    )
    .await;
    let untracked = missing_key["result"]["structuredContent"]["id"]
        .as_i64()
        .unwrap();
    let automatic: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM project_task_events WHERE task_id=$1 AND event_type='create' AND actor_agent_id=$2)",
    ).bind(i32::try_from(untracked).unwrap()).bind(agent).fetch_one(pool).await.unwrap();
    assert!(automatic);
    let invalid_key = response(
        call(
            "project_create",
            json!({"project_id":project,"title":"Malformed event","event_id":"bad-id"}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(invalid_key["result"]["isError"], true);
    let created = response(call("project_create", input.clone()), StatusCode::OK).await;
    let id = &created["result"]["structuredContent"]["id"];
    assert!(id.is_number(), "{created}");
    let retry = response(call("project_create", input), StatusCode::OK).await;
    assert_eq!(&retry["result"]["structuredContent"]["id"], id);
    let read = || call("project_get", json!({"id":id}));
    let task = response(read(), StatusCode::OK).await;
    assert_eq!(task["result"]["structuredContent"]["owner_agent_id"], agent);
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await
        .unwrap();
    let revoked = response(read(), StatusCode::OK).await;
    assert_eq!(revoked["result"]["isError"], true);
    assert!(!revoked.to_string().contains("Native synthetic task"));
    server.abort();
}
