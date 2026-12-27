use super::*;
use crate::core::params;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SECRET: &str = "synthetic-candidate-credential";
fn candidate(url: &str, agent: i32) -> Value {
    json!({"agent_id":agent,"definition":{"code":"synthetic_inventory","label":"Synthetic inventory",
      "mcp_config":{"type":"http","url":url,"auth":{"type":"bearer","param":"token"}},
      "connection_schema":{"params":{"token":{"type":"password"}}}},
      "params":{"token":SECRET}})
}

#[test]
fn candidate_validation_rejects_credential_transfer() {
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let mut body = candidate("https://synthetic.invalid/mcp", 4);
    let valid = |data: &Value| {
        candidates::validate(&serde_json::from_value(data.clone()).unwrap(), &key).is_some()
    };
    assert!(valid(&body));
    for url in [
        "file:///tmp/ignored",
        "https://synthetic.invalid/?credential=secret",
        "https://user@synthetic.invalid/",
        "https://synthetic.invalid/${connection:token}",
    ] {
        assert!(!valid(&candidate(url, 4)), "{url}");
    }
    body["definition"]["connection_schema"]["params"]["token"]["type"] = json!("string");
    assert!(!valid(&body));
}

async fn mcp(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if headers.get("authorization").and_then(|v| v.to_str().ok())
        != Some("Bearer synthetic-candidate-credential")
    {
        return (
            StatusCode::UNAUTHORIZED,
            "Remote message must remain private",
        )
            .into_response();
    }
    if body["method"] == "notifications/initialized" {
        return StatusCode::ACCEPTED.into_response();
    }
    let result = match body["method"].as_str() {
        Some("initialize") => json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}),
        Some("tools/list") if body["params"]["cursor"] == "second" => {
            json!({"tools":[{"name":"read","description":"Read inventory"}]})
        }
        Some("tools/list") => {
            json!({"tools":[{"name":"list","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}],"nextCursor":"second"})
        }
        _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
}

async fn serve(routes: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    (
        origin,
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() }),
    )
}

#[tokio::test]
async fn mcp_preview_rejects_missing_environment_before_network_or_process() {
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let pool = PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap();
    let headers = HeaderMap::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rpc", listener.local_addr().unwrap());
    let mut input = Input {
        service_id: None,
        code: "synthetic".into(),
        params: Params::new(),
        mcp_config: json!({"env":{"SYNTHETIC":"prefix-${connection:token}"}}),
    };
    for mode in ["http", "sse"] {
        input.mcp_config["type"] = json!(mode);
        input.mcp_config["url"] = json!(url);
        for token in [None, Some(String::new())] {
            input.params.insert("token".into(), token);
            let report = tokio::select! {
                _ = listener.accept() => panic!("missing environment triggered network I/O"),
                report = diagnose(&pool, &key, &headers, &input, &Value::Null) => report,
            };
            assert_eq!(report["failure_kind"], "configuration");
            assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
        }
    }
    input.mcp_config = json!({"type":"stdio","env":{"SYNTHETIC":"${connection:token}"}});
    let check = |input: &Input| stdio_report(&headers, input, &Value::Null, Some(&key));
    input.params.insert("token".into(), Some(SECRET.into()));
    assert_eq!(check(&input)["failure_kind"], "configuration");
    input.mcp_config["command"] = json!("synthetic-unavailable");
    input.params.clear();
    assert_eq!(check(&input)["failure_kind"], "configuration");
    input.params.insert("token".into(), Some(SECRET.into()));
    let report = check(&input);
    assert_eq!(report["failure_kind"], "process");
    assert!(!report.to_string().contains(SECRET));
    input.mcp_config["auth"] = json!({"type":"basic"});
    assert_eq!(check(&input)["failure_kind"], "configuration");
}

#[tokio::test]
async fn mcp_preview_negotiates_pages_and_reports_sanitized_errors() {
    crate::core::tls::install_default();
    let pool = PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap();
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let (base, server) = serve(Router::new().route("/rpc", post(mcp)).route(
        "/redirect",
        post(|| async { axum::response::Redirect::temporary("/rpc") }),
    ))
    .await;
    let input = |url: &str, token: &str| Input {
        service_id: None,
        code: "synthetic".into(),
        params: BTreeMap::from([("token".into(), Some(token.into()))]),
        mcp_config: candidate(url, 4)["definition"]["mcp_config"].clone(),
    };
    let (long_base, long_server) = serve(Router::new().route(
        "/rpc",
        post(|Json(body): Json<Value>| async move {
            let id = &body["id"];
            let result = match body["method"].as_str() {
                Some("initialize") => {
                    json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}}})
                }
                Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
                Some("tools/list") => {
                    let page = body["params"]["cursor"]
                        .as_str()
                        .unwrap_or("1")
                        .parse::<u64>()
                        .unwrap();
                    assert_eq!(id, &(page + 1));
                    let mut data = json!({"tools":[{"name":format!("page_{page}")}]});
                    if page == 12 {
                        data["tools"][0]["description"] = json!("d".repeat(2 * 1024 * 1024 + 1));
                    } else {
                        data["nextCursor"] = json!((page + 1).to_string());
                    }
                    data
                }
                _ => return StatusCode::BAD_REQUEST.into_response(),
            };
            Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
        }),
    ))
    .await;
    let large = input(&format!("{long_base}/rpc"), SECRET);
    let all = diagnose(&pool, &key, &HeaderMap::new(), &large, &Value::Null).await;
    assert_eq!(all["success"], true);
    assert_eq!(all["tools"].as_array().unwrap().len(), 12);
    assert_eq!(
        all["tools"][11]["description"].as_str().unwrap().len(),
        2 * 1024 * 1024 + 1
    );
    assert_eq!(all["truncated"], false);
    long_server.abort();
    let url = format!("{base}/rpc");
    let headers = HeaderMap::new();
    let mut valid = input(&url, SECRET);
    valid.mcp_config["env"] = json!({"SYNTHETIC":"prefix-${connection:token}"});
    let ok = diagnose(&pool, &key, &headers, &valid, &Value::Null).await;
    assert_eq!(ok["success"], true, "{ok}");
    assert_eq!(ok["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(ok["tools"][1]["name"], "read");
    let stages = ok["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["stage"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        stages,
        [
            "configuration",
            "dns",
            "tcp",
            "tls",
            "authentication",
            "protocol",
            "discovery"
        ]
    );
    for (url, token, kind) in [
        (url.as_str(), "bad-credential", "authentication"),
        (&format!("{base}/redirect"), SECRET, "protocol"),
        ("http://169.254.169.254/", SECRET, "configuration"),
    ] {
        let error = diagnose(&pool, &key, &headers, &input(url, token), &Value::Null).await;
        assert_eq!(error["failure_kind"], kind, "{error}");
        assert!(!error.to_string().contains(token));
        assert!(!error.to_string().contains("Remote message"));
    }
    server.abort();
}
async fn principal(pool: &PgPool, role: i32) -> (i32, i32, String) {
    let marker = Uuid::new_v4().simple().to_string();
    let email = format!("administration-{marker}@example.invalid");
    let user:i32=sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id")
       .bind(&email).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let agent:i32=sqlx::query_scalar("WITH title AS (INSERT INTO public.titles(label,gender) VALUES($2,'N') RETURNING id)
       INSERT INTO public.agents(user_id,title_id,code,first_name,last_name) SELECT $1,id,$2,'Synthetic','Administrator' FROM title RETURNING id")
       .bind(user).bind(marker).fetch_one(pool).await.unwrap();
    (user, agent, email)
}

fn token(role: i32, user: i32, email: &str, key: &str) -> String {
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_mcp_preview_is_scoped_and_transient() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let key = Arc::new(
        Encryption::from_master_key(
            Some(
                &std::env::var("ENCRYPTION_MASTER_KEY")
                    .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into()),
            ),
            false,
        )
        .unwrap(),
    );
    let signature = params::auth_key(&pool, &key).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("mcp-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='SERVICE_EDIT'")
        .bind(role).execute(&pool).await.unwrap();
    let (owner, agent, email) = principal(&pool, role).await;
    let (_, other, _) = principal(&pool, role).await;
    let access = token(role, owner, &email, &signature);
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let (base, server) = serve(crate::app::services::routes().with_state(state)).await;
    let (upstream, provider) = serve(Router::new().route("/rpc", post(mcp))).await;
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client
            .get(format!("{base}/api/services/capabilities"))
            .bearer_auth(&access)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let prepare = |agent| {
        client
            .post(format!("{base}/api/services/mcp-candidates"))
            .bearer_auth(&access)
            .json(&candidate(&format!("{upstream}/rpc"), agent))
    };
    assert_eq!(prepare(other).send().await.unwrap().status(), 404);
    let created = prepare(agent).send().await.unwrap();
    assert_eq!(created.status(), 201);
    let response: Value = created.json().await.unwrap();
    assert!(!response.to_string().contains(SECRET));
    assert_eq!(response["expires_in_seconds"], 900);
    let reference = response["reference"].as_str().unwrap();
    assert_eq!(
        client
            .post(format!("{base}/internal/services/mcp-candidates/resolve"))
            .json(&reference)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(candidates::lookup(reference, other, &key).is_none());
    let candidate = serde_json::to_value(candidates::lookup(reference, agent, &key).unwrap()).unwrap();
    let config = &candidate["definition"];
    let test = || {
        client.post(format!("{base}/api/services/test-mcp")).bearer_auth(&access)
        .json(&json!({"code":config["code"],"mcp_config":config["mcp_config"],"params":candidate["params"]}))
    };
    let report = test().send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(report["success"], true, "{report}");
    assert!(!report.to_string().contains(SECRET));
    let stdio = || {
        client
            .post(format!("{base}/api/services/test-mcp"))
            .bearer_auth(&access)
            .json(&json!({
                "code":config["code"],
                "mcp_config":{"type":"stdio","command":"synthetic-unavailable","args":[]},
                "params":{"token":SECRET}
            }))
    };
    let report = stdio().send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(report["success"], false, "{report}");
    assert_eq!(report["failure_kind"], "process");
    assert_eq!(report["diagnostics"][0]["stage"], "configuration");
    assert_eq!(report["diagnostics"][1]["stage"], "dns");
    assert_eq!(report["diagnostics"][1]["status"], "skipped");
    assert_eq!(report["diagnostics"][2]["stage"], "process");
    assert_eq!(report["diagnostics"][2]["status"], "error");
    assert_eq!(report["tools"], json!([]));
    assert!(!report.to_string().contains(SECRET));
    // Both agent operations resolve only this agent's reference. No secret
    // becomes part of the approval snapshot, diagnostic or creation result.
    use crate::app::services::{
        delegated_definition, external_mcp::diagnostic::Prepared,
        native_capabilities::ServiceChange as Op,
    };
    let args = json!({"candidate_reference":reference});
    let mut tx = pool.begin().await.unwrap();
    assert!(
        Prepared::resolve(&mut tx, &key, other, Op::TestService, &args)
            .await
            .is_err()
    );
    let probe = Prepared::resolve(&mut tx, &key, agent, Op::TestService, &args)
        .await
        .unwrap();
    assert!(!probe.snapshot().to_string().contains(SECRET));
    tx.commit().await.unwrap();
    let diagnostic = probe.execute(&pool).await;
    assert_eq!(diagnostic["diagnostic"]["total"], 2);
    assert!(!diagnostic.to_string().contains(SECRET));
    let mut tx = pool.begin().await.unwrap();
    assert!(
        delegated_definition::snapshot(&mut tx, other, Op::Add, &args, &key)
            .await
            .is_err()
    );
    let before = delegated_definition::snapshot(&mut tx, agent, Op::Add, &args, &key)
        .await
        .unwrap();
    assert_eq!(before["eligible"], true);
    assert!(!before.to_string().contains(SECRET));
    let created = delegated_definition::apply(&mut tx, agent, Op::Add, &args, &before, &key)
        .await
        .unwrap();
    assert!(!created.to_string().contains(SECRET));
    let stored: String =
        sqlx::query_scalar("SELECT global_params#>>'{token,value}' FROM services WHERE code=$1")
            .bind(config["code"].as_str().unwrap())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(key.decrypt(&stored).unwrap(), SECRET);
    assert_eq!(
        delegated_definition::snapshot(&mut tx, agent, Op::Add, &args, &key)
            .await
            .unwrap()["eligible"],
        false
    );
    tx.rollback().await.unwrap();
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(test().send().await.unwrap().status(), 403);
    assert_eq!(stdio().send().await.unwrap().status(), 403);
    assert_eq!(prepare(agent).send().await.unwrap().status(), 403);
    provider.abort();
    server.abort();
}

#[tokio::test]
async fn mcp_preview_legacy_sse_scopes_credentials_and_redacts_echoed_schema_keys() {
    crate::core::tls::install_default();
    let pool = PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap();
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let response = |path: &str| {
        let init = json!({"id":1,"jsonrpc":"2.0","result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}}}});
        let list = json!({"id":2,"jsonrpc":"2.0","result":{"tools":[{"name":"inventory","description":SECRET,
            "inputSchema":{"type":"object","properties":{(SECRET):{"type":"string"}}}}]}});
        (
            [("content-type", "text/event-stream")],
            format!(
                "event: endpoint\ndata: {path}\n\nevent: message\ndata: {init}\n\nevent: message\ndata: {list}\n\n"
            ),
        )
    };
    let (base, server) = serve(
        Router::new()
            .route(
                "/events",
                axum::routing::get(move || async move { response("/rpc?session=synthetic") }),
            )
            .route(
                "/other",
                axum::routing::get(
                    move || async move { response("https://elsewhere.invalid/rpc") },
                ),
            )
            .route(
                "/rpc",
                post(|headers: HeaderMap| async move {
                    if headers.get("x-secret").is_some_and(|v| v == SECRET) {
                        StatusCode::ACCEPTED
                    } else {
                        StatusCode::UNAUTHORIZED
                    }
                }),
            ),
    )
    .await;
    let url = format!("{base}/events");
    let previous = json!({"type":"sse","url":url,"headers":{"X-Secret":key.encrypt(SECRET)}});
    let mut input = Input {
        code: "synthetic".into(),
        service_id: Some(42),
        params: Params::new(),
        mcp_config: json!({"type":"sse","url":url,"headers":{"X-Secret":"********"}}),
    };
    let headers = HeaderMap::new();
    let report = diagnose(&pool, &key, &headers, &input, &previous).await;
    assert_eq!(report["success"], true, "{report}");
    assert_eq!(report["tools"][0]["name"], "inventory");
    assert!(!report.to_string().contains(SECRET));
    input.mcp_config["url"] = json!(format!("{base}/other"));
    assert_eq!(
        diagnose(&pool, &key, &headers, &input, &previous).await["failure_kind"],
        "configuration"
    );
    input.mcp_config["headers"]["X-Secret"] = json!(SECRET);
    assert_eq!(
        diagnose(&pool, &key, &headers, &input, &previous).await["failure_kind"],
        "protocol"
    );
    server.abort();
}
