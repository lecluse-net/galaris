use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::process::external_discovery::{self, DefinitionDiscovery},
    core::{
        http::AppState,
        crypto::Encryption, params,
    },
};

use super::{
    SERVICE_CODE,
    client::{N8nClient, base_url},
    discover_definitions,
    engine::{Configuration, Engine, RunReference, RunStatus, WebhookFile},
};

const KEY: &str = "synthetic-n8n-api-secret";
const WEBHOOK: &str = "synthetic-webhook-secret";
const CALLBACK: &str = "synthetic-callback-secret";

#[derive(Default)]
struct RemoteState {
    requests: Vec<(Method, String, HeaderMap, Value)>,
    receipt_by_key: BTreeMap<String, String>,
    definition_status: Option<StatusCode>,
    webhook_has_id: bool,
    lose_first_response: bool,
    bad_path: bool,
    repeat_cursor: bool,
    large_page: bool,
    stop_mode: &'static str,
}

type Remote = Arc<Mutex<RemoteState>>;

struct Server {
    url: String,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start(app: Router) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server { url, task }
}

async fn provider() -> (Server, Remote) {
    let state: Remote = Default::default();
    let app = Router::new()
        .fallback(remote_response)
        .with_state(state.clone());
    (start(app).await, state)
}

async fn remote_response(State(state): State<Remote>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, 64_000).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().unwrap_or_default();
    let mut state = state.lock().await;
    state.requests.push((
        parts.method.clone(),
        parts.uri.to_string(),
        parts.headers.clone(),
        body,
    ));
    if path.starts_with("/n8n/api/")
        && parts.headers.get("x-n8n-api-key") != Some(&KEY.parse().unwrap())
    {
        return (StatusCode::UNAUTHORIZED, KEY).into_response();
    }
    let result = match (parts.method, path.as_str()) {
        (Method::GET, "/n8n/api/v1/workflows") => {
            if state.large_page {
                return vec![b'x'; 8 * 1024 * 1024 + 1].into_response();
            }
            if let Some(status) = state.definition_status {
                if status == StatusCode::FOUND {
                    return (status, [("location", "/redirect-target")], KEY).into_response();
                }
                return (status, KEY).into_response();
            }
            if query.contains("cursor=") {
                let cursor = state.repeat_cursor.then_some("next?&=");
                json!({"data":[{"id":"second","name":"Same name"}], "nextCursor":cursor})
            } else {
                json!({"data":[{"id":"first","name":"Same name","active":true}], "nextCursor":"next?&="})
            }
        }
        (Method::GET, "/n8n/api/v1/workflows/first") => {
            let path = if state.bad_path {
                "../outside"
            } else {
                "invoice/intake"
            };
            json!({"id":"first","name":"Synthetic invoices","active":true,
                "nodes":[{"type":"n8n-nodes-base.webhook","parameters":{"path":path,"httpMethod":"POST"}}]})
        }
        (Method::PUT, "/n8n/api/v1/workflows/first") => json!({"id":"first"}),
        (Method::GET, "/n8n/api/v1/credentials") => json!({"data":[]}),
        (Method::POST, "/n8n/api/v1/credentials") => json!({"id":"credential"}),
        (Method::GET, "/n8n/api/v1/executions") => json!({"data":[]}),
        (Method::POST, "/n8n/webhook/invoice/intake") => {
            if !state.webhook_has_id {
                return Json(json!({"message":"Accepted, but no reference"})).into_response();
            }
            let key = parts.headers["idempotency-key"]
                .to_str()
                .unwrap()
                .to_owned();
            let first = !state.receipt_by_key.contains_key(&key);
            state
                .receipt_by_key
                .entry(key)
                .or_insert_with(|| "42".into());
            if first && state.lose_first_response {
                return (StatusCode::SERVICE_UNAVAILABLE, "Receipt unavailable").into_response();
            }
            json!({"executionId":42,"note":format!("{KEY} {WEBHOOK} {CALLBACK}")})
        }
        (Method::GET, "/n8n/api/v1/executions/wrong") => {
            json!({"id":"different","status":"success"})
        }
        (Method::GET, "/n8n/api/v1/executions/failed") => json!({"id":"failed","status":"crashed",
            "data":{"resultData":{"error":{"name":"NodeApiError","node":{"name":"Synthetic node"},
            "message":format!("Unreadable {KEY} {WEBHOOK} {CALLBACK}")}}}}),
        (Method::GET, "/n8n/api/v1/executions/42") => {
            json!({"id":"42","status":"success","workflowId":"first",
            "data":{"resultData":{"lastNodeExecuted":"result","runData":{"result":[
                {"data":{"main":[[{"json":{"invoice_id":"obsolete"}}]]}},
                {"data":{"main":[null,[{"text":"skip"},{"json":{"invoice_id":"synthetic-42"}},
                    {"json":{"invoice_id":"later"}}]]}}
            ]}}}})
        }
        (Method::POST, "/n8n/api/v1/executions/42/stop") => match state.stop_mode {
            "unsupported" => return (StatusCode::NOT_FOUND, "Not exposed").into_response(),
            "acknowledgement" => json!({}),
            "other-run" => json!({"id":"wrong","status":"stopped"}),
            _ => json!({"id":"42","status":"stopped"}),
        },
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(result).into_response()
}

#[tokio::test]
async fn invalid_catalogues_are_not_read_unboundedly_or_returned_partially() {
    let (server, remote) = provider().await;
    let engine = Engine::new(configuration(&server.url)).unwrap();
    remote.lock().await.repeat_cursor = true;
    assert_eq!(
        engine.sync_definitions().await.unwrap_err().code,
        "invalid_response"
    );
    assert_eq!(remote.lock().await.requests.len(), 2);
    // A large proxy error is still an invalid catalogue regardless of size.
    remote.lock().await.large_page = true;
    assert_eq!(
        engine.health().await.unwrap_err().code,
        "invalid_response"
    );
    assert_eq!(remote.lock().await.requests.len(), 3);
}

#[tokio::test]
async fn catalogue_keeps_late_workflows_and_convertible_metadata_across_large_pages() {
    let source = Router::new().fallback(|uri: axum::http::Uri| async move {
        let page: usize = uri.query().map_or(0, |query| {
            query.strip_prefix("cursor=").unwrap().parse().unwrap()
        });
        let rows: Vec<_> = (0..250).map(|row| {
            let id = page * 250 + row;
            match id {
                0 => json!({"id":"   ","name":"Missing identity"}),
                1 => json!({"id":id,"name":"   ","active":"ON"}),
                2 => json!({"id":id,"name":"Second","active":0}),
                3 => json!({"id":id,"name":"Third","active":1}),
                _ => json!({"id":id.to_string(),"name":format!("Workflow {id}"),"active":"false"}),
            }
        }).collect();
        let mut payload = json!({"data":rows,"nextCursor":(page < 200).then_some(page + 1)});
        if page < 4 {
            payload["data"][1]["description"] = Value::String("x".repeat(8 * 1024 * 1024 + 1));
        }
        Json(payload)
    });
    let server = start(source).await;
    let mut config = configuration(&server.url);
    config.timeout = Duration::from_secs(60);
    let list = Engine::new(config).unwrap().sync_definitions().await.unwrap();
    assert_eq!(list.len(), 50_249);
    assert_eq!(list[0].engine_process_id, "1");
    assert_eq!(list[0].label, "1");
    assert!(list[0].active);
    assert!(!list[1].active);
    assert!(list[2].active);
    assert_eq!(list.last().unwrap().label, "Workflow 50249");
    assert!(!list.last().unwrap().active);
}

#[tokio::test]
async fn webhook_encodes_path_segments_and_keeps_exact_ids_and_diagnostics() {
    let server = start(Router::new().fallback(|request: Request| async move {
        let uri = request.uri();
        assert!(uri.query().is_some_and(|q| q.split('&').any(|p| p == "tenant=synthetic")));
        match (request.method(), uri.path()) {
            (&Method::GET, "/n8n/api/v1/workflows/7") => Json(json!({
                "id":7,"nodes":[{"type":"n8n-nodes-base.webhook",
                    "parameters":{"httpMethod":["GET","POST"],"path":"orders//100%?issue#7"}}]
            })).into_response(),
            (&Method::POST, "/n8n/webhook/orders//100%25%3Fissue%237") => {
                let body = r#"{"executionId":18446744073709551616}"#;
                body.into_response()
            }
            (&Method::GET, "/n8n/api/v1/executions/18446744073709551616") => {
                Json(json!({"id":"18446744073709551616","status":"failed","data":{"resultData":{
                    "error":{"name":"N".repeat(121),"node":{"name":"A".repeat(256)},
                             "message":format!("{} {CALLBACK} end","M".repeat(2_001))}
                }}})).into_response()
            }
            (&Method::POST, "/n8n/api/v1/executions/18446744073709551616/stop") =>
                format!("{} {KEY} queued","S".repeat(2_001)).into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    })).await;
    let mut config = configuration(&server.url);
    config.api_base.push_str("?tenant=synthetic#ignored");
    let engine = Engine::new(config).unwrap();
    let mut run = RunReference {
        id: Uuid::new_v4(),
        engine_run_id: None,
        correlation_id: "one",
        callback_token: CALLBACK,
    };
    let receipt = engine.start_run("7", &run, Default::default(), &[]).await.unwrap();
    assert_eq!(receipt.engine_run_id, "18446744073709551616");
    run.engine_run_id = Some(&receipt.engine_run_id);
    let error = engine.get_run(&run).await.unwrap().error.unwrap();
    assert_eq!(error.code, "N".repeat(121));
    assert_eq!(error.node_name.unwrap(), "A".repeat(256));
    assert_eq!(error.message, format!("{} *** end", "M".repeat(2_001)));
    let stop = engine.cancel_run(&run).await.unwrap();
    assert_eq!(stop.status, RunStatus::Cancelling);
    assert_eq!(stop.raw["text"], format!("{} *** queued", "S".repeat(2_001)));
}

fn configuration(base: &str) -> Configuration {
    Configuration {
        api_base: format!("{base}/n8n/"),
        api_key: KEY.into(),
        webhook_base: String::new(),
        webhook_auth_header: "X-Webhook-Secret".into(),
        webhook_auth_token: WEBHOOK.into(),
        callback_base: "https://galaris.example.invalid/prefix/".into(),
        callback_auth_header: "X-Callback-Secret".into(),
        timeout: Duration::from_secs(5),
    }
}

#[tokio::test]
async fn catalogue_paginates_on_the_configured_origin_and_health_is_read_only() {
    let (server, remote) = provider().await;
    let engine = Engine::new(configuration(&server.url)).unwrap();
    let definitions = engine.sync_definitions().await.unwrap();
    assert_eq!(definitions.len(), 2);
    assert_eq!(definitions[0].engine_process_id, "first");
    assert_eq!(definitions[1].engine_process_id, "second");
    assert_eq!(definitions[0].label, definitions[1].label);
    assert!(definitions[0].active);
    assert!(!definitions[1].active);
    assert_eq!(engine.health().await.unwrap(), 2);
    remote.lock().await.definition_status = Some(StatusCode::FOUND);
    let redirect = engine.health().await.unwrap_err();
    assert_eq!(redirect.code, "unexpected_redirect");
    assert!(!redirect.retryable);
    let requests = remote.lock().await;
    assert_eq!(requests.requests.len(), 5);
    assert!(
        requests
            .requests
            .iter()
            .all(|(method, uri, _, _)| *method == Method::GET
                && uri.starts_with("/n8n/api/v1/workflows"))
    );
    assert_eq!(
        requests.requests[1].1,
        "/n8n/api/v1/workflows?cursor=next%3F%26%3D"
    );
}

#[tokio::test]
async fn replays_only_under_stable_correlation_and_follows_the_exact_execution() {
    let (server, remote) = provider().await;
    {
        let mut state = remote.lock().await;
        state.webhook_has_id = true;
        state.lose_first_response = true;
    }
    let engine = Engine::new(configuration(&server.url)).unwrap();
    let id = Uuid::new_v4();
    let run = RunReference {
        id,
        engine_run_id: None,
        correlation_id: "stable-invoice-receipt",
        callback_token: CALLBACK,
    };
    let input = || {
        json!({"invoice_number":"synthetic-42"})
            .as_object()
            .unwrap()
            .clone()
    };
    let files = [WebhookFile {
        id: "attachment-1",
        filename: "invoice.pdf",
        content_type: "application/pdf",
        size: Some(12),
        description: "Synthetic PDF",
        slot: None,
        download_url: "https://galaris.example.invalid/files/input",
        expires_at: Utc::now(),
    }];
    let missing = engine
        .start_run("first", &run, input(), &files)
        .await
        .unwrap_err();
    assert_eq!(missing.code, "engine_unreachable");
    assert!(missing.retryable);
    assert!(missing.webhook_attempted);
    assert_eq!(remote.lock().await.requests.len(), 2, "no implicit retry");
    let receipt = engine
        .start_run("first", &run, input(), &files)
        .await
        .unwrap();
    let external = receipt.engine_run_id;
    assert_eq!(external, "42");
    assert_eq!(receipt.raw, json!({"executionId":42,"note":"*** *** ***"}));
    {
        let state = remote.lock().await;
        assert_eq!(state.receipt_by_key.len(), 1);
        assert_eq!(state.requests.len(), 4);
        let launch = &state.requests[1];
        assert_eq!(launch.2["idempotency-key"], "stable-invoice-receipt");
        assert_eq!(launch.2["x-galaris-run-id"], id.to_string());
        assert_eq!(
            launch.2["x-galaris-callback-url"],
            format!("https://galaris.example.invalid/prefix/api/processes/runs/{id}/events")
        );
        assert_eq!(launch.2["x-webhook-secret"], WEBHOOK);
        assert_eq!(launch.2["x-callback-secret"], CALLBACK);
        assert!(!launch.2.contains_key("x-n8n-api-key"));
        assert_eq!(launch.2, state.requests[3].2);
        assert_eq!(launch.3, state.requests[3].3);
        let file = launch.3["files"][0].as_object().unwrap();
        assert_eq!(file["kind"], "galaris_file_ref");
        for internal in ["task_id", "uri", "runtime", "launch_snapshot"] {
            assert!(!file.contains_key(internal));
        }
    }
    let run = RunReference {
        engine_run_id: Some(&external),
        ..run
    };
    let snapshot = engine.get_run(&run).await.unwrap();
    assert_eq!(snapshot.status, RunStatus::Success);
    assert_eq!(snapshot.engine_run_id.as_deref(), Some("42"));
    assert_eq!(snapshot.output.unwrap()["invoice_id"], "synthetic-42");
    assert!(
        remote
            .lock()
            .await
            .requests
            .last()
            .unwrap()
            .1
            .ends_with("?includeData=true")
    );
    assert_eq!(
        engine.correlated_status("first", "42").await.unwrap(),
        RunStatus::Success
    );
    assert!(
        remote
            .lock()
            .await
            .requests
            .last()
            .unwrap()
            .1
            .ends_with("?includeData=false")
    );
    assert_eq!(
        engine
            .correlated_status("other", "42")
            .await
            .unwrap_err()
            .code,
        "invalid_response"
    );
    let unrelated = RunReference {
        engine_run_id: Some("wrong"),
        ..run
    };
    assert_eq!(
        engine.get_run(&unrelated).await.err().unwrap().code,
        "invalid_response"
    );
    let failed = RunReference {
        engine_run_id: Some("failed"),
        ..run
    };
    let error = engine.get_run(&failed).await.unwrap().error.unwrap();
    assert_eq!(error.code, "NodeApiError");
    assert_eq!(error.node_name.as_deref(), Some("Synthetic node"));
    assert_eq!(error.message, "Unreadable *** *** ***");
    for (mode, expected) in [
        ("acknowledgement", RunStatus::Cancelling),
        ("confirmed", RunStatus::Cancelled),
    ] {
        remote.lock().await.stop_mode = mode;
        assert_eq!(engine.cancel_run(&run).await.unwrap().status, expected);
    }
    remote.lock().await.stop_mode = "other-run";
    assert_eq!(
        engine.cancel_run(&run).await.err().unwrap().code,
        "invalid_response"
    );
    remote.lock().await.stop_mode = "unsupported";
    assert_eq!(
        engine.cancel_run(&run).await.err().unwrap().code,
        "cancel_unsupported"
    );
}

#[tokio::test]
async fn invalid_launch_is_not_replayed_or_redirected() {
    let (server, remote) = provider().await;
    let engine = Engine::new(configuration(&server.url)).unwrap();
    let run = RunReference {
        id: Uuid::new_v4(),
        engine_run_id: None,
        correlation_id: "one",
        callback_token: CALLBACK,
    };
    assert_eq!(
        engine.get_run(&run).await.unwrap().status,
        RunStatus::Unknown
    );
    assert_eq!(
        engine.cancel_run(&run).await.err().unwrap().code,
        "cancel_unsupported"
    );
    assert!(remote.lock().await.requests.is_empty());
    remote.lock().await.bad_path = true;
    assert_eq!(
        engine
            .start_run("first", &run, Default::default(), &[])
            .await
            .unwrap_err()
            .code,
        "invalid_webhook_url"
    );
    assert_eq!(remote.lock().await.requests.len(), 1);
    remote.lock().await.bad_path = false;
    let failure = engine
        .start_run("first", &run, Default::default(), &[])
        .await
        .unwrap_err();
    assert_eq!(failure.code, "missing_execution_id");
    assert!(!failure.retryable);
    assert!(failure.webhook_attempted);
    let mut config = configuration(&server.url);
    config.callback_auth_header = "Idempotency-Key".into();
    let engine = Engine::new(config).unwrap();
    let failure = engine
        .start_run("first", &run, Default::default(), &[])
        .await
        .unwrap_err();
    assert_eq!(failure.code, "invalid_auth_header");
    assert!(!failure.webhook_attempted);
    assert_eq!(remote.lock().await.requests.len(), 3);
}

#[tokio::test]
async fn prepared_launch_can_be_abandoned_and_does_not_restart_the_timeout() {
    let (server, remote) = provider().await;
    let mut config = configuration(&server.url);
    config.timeout = Duration::from_secs(1);
    let engine = Engine::new(config).unwrap();
    let run = RunReference {
        id: Uuid::new_v4(),
        engine_run_id: None,
        correlation_id: "synthetic-pending",
        callback_token: CALLBACK,
    };
    let cancelled = engine.prepare_start("first", &run).await.unwrap();
    drop(cancelled);
    let pending = engine.prepare_start("first", &run).await.unwrap();
    // The local recheck uses the same deadline as discovery and delivery.
    tokio::time::sleep(engine.timeout()).await;
    let error = engine
        .deliver_start(pending, Default::default(), &[])
        .await
        .unwrap_err();
    assert_eq!(error.code, "engine_timeout");
    assert!(!error.webhook_attempted);
    let state = remote.lock().await;
    assert_eq!(state.requests.len(), 2);
    assert!(
        state
            .requests
            .iter()
            .all(|(method, _, _, _)| *method == Method::GET)
    );
}

#[tokio::test]
async fn launch_binds_encrypted_settings_and_keeps_api_credentials_off_the_webhook() {
    let (api, discovery) = provider().await;
    let (hook, delivery) = provider().await;
    delivery.lock().await.webhook_has_id = true;
    let encryption =
        Encryption::from_master_key(Some("synthetic transport fixture master key"), false).unwrap();
    let mut settings: BTreeMap<String, Option<String>> = [
        ("PROCESS_N8N_BASE_URL", format!("{}/n8n", api.url)),
        ("PROCESS_N8N_API_TOKEN", encryption.encrypt(KEY)),
        ("PROCESS_N8N_WEBHOOK_BASE_URL", format!("{}/n8n", hook.url)),
        (
            "PROCESS_N8N_WEBHOOK_AUTH_TOKEN",
            encryption.encrypt(WEBHOOK),
        ),
        ("PROCESS_START_TIMEOUT_SECONDS", "2".to_owned()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), Some(value)))
    .collect();
    settings.retain(|name, _| super::LAUNCH_SETTINGS.contains(&name.as_str()));
    let run = RunReference {
        id: Uuid::new_v4(),
        engine_run_id: None,
        correlation_id: "synthetic-correlation",
        callback_token: CALLBACK,
    };
    let host = "https://example.invalid/local/";
    let engine = super::prepare_launch(Some(&encryption), &settings, host).unwrap();
    let failure = engine
        .start_run("unavailable", &run, Default::default(), &[])
        .await
        .unwrap_err();
    assert_eq!(failure.code, "not_found");
    assert!(!failure.webhook_attempted);
    assert!(delivery.lock().await.requests.is_empty());
    let receipt = engine
        .start_run("first", &run, Default::default(), &[])
        .await
        .unwrap();
    assert_eq!(receipt.engine_run_id, "42");
    assert_eq!(receipt.raw["note"], "*** *** ***");
    let api = discovery.lock().await;
    assert_eq!(api.requests.len(), 2);
    for (method, _, headers, _) in &api.requests {
        assert_eq!(method, Method::GET);
        assert_eq!(headers["x-n8n-api-key"], KEY);
        assert!(!headers.contains_key("x-galaris-callback-token"));
        assert!(!headers.contains_key("x-galaris-webhook-token"));
    }
    let hook = delivery.lock().await;
    assert_eq!(hook.requests.len(), 1);
    let (_, path, headers, body) = &hook.requests[0];
    assert_eq!(path, "/n8n/webhook/invoice/intake");
    assert_eq!(headers["x-galaris-webhook-token"], WEBHOOK);
    assert_eq!(headers["x-galaris-callback-token"], CALLBACK);
    assert_eq!(
        headers["x-galaris-callback-url"],
        format!("{host}api/processes/runs/{}/events", run.id)
    );
    assert!(!headers.contains_key("x-n8n-api-key"));
    assert_eq!(body, &json!({}));
}

#[tokio::test]
async fn public_api_client_preserves_control_methods_and_classifies_safely() {
    let (server, remote) = provider().await;
    let config = configuration(&server.url);
    let base = base_url(&config.api_base, "invalid_api_url").unwrap();
    let client = N8nClient::new(&base, KEY, config.timeout).unwrap();
    let mut ids = Vec::new();
    let count = client.visit_workflows(Some(false), |mut row| {
        ids.push(row.remove("id").unwrap());
        Ok(())
    }).await.unwrap();
    assert_eq!(count, 2);
    assert_eq!(ids, vec![json!("first"), json!("second")]);
    assert_eq!(
        client
            .update_workflow("first", &Default::default())
            .await
            .unwrap()["id"],
        "first"
    );
    assert!(client.list_credentials().await.unwrap().is_empty());
    assert_eq!(
        client
            .create_credential("Synthetic", "fixture", &Default::default())
            .await
            .unwrap()["id"],
        "credential"
    );
    assert!(
        client
            .list_executions(Some("first"), 300)
            .await
            .unwrap()
            .is_empty()
    );
    for (status, code, retryable) in [
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited", true),
        (StatusCode::FORBIDDEN, "unauthorized", false),
        (StatusCode::NOT_FOUND, "not_found", false),
        (StatusCode::OK, "invalid_response", false), // Proxy login page, not JSON.
    ] {
        remote.lock().await.definition_status = Some(status);
        let error = client.visit_workflows(None, |_| Ok(())).await.unwrap_err();
        assert_eq!((error.code, error.retryable), (code, retryable));
        assert!(!error.to_string().contains(KEY));
    }
    let state = remote.lock().await;
    assert_eq!(state.requests[0].1, "/n8n/api/v1/workflows?active=false");
    assert_eq!(
        state.requests[5].1,
        "/n8n/api/v1/executions?limit=250&workflowId=first"
    );
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_n8n_diagnostics_and_process_catalogue_enforce_rights_and_do_not_launch() {
    let _settings = crate::external_provider_fixture::EXTERNAL_SETTINGS.lock().await;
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
    let encryption = Arc::new(
        Encryption::from_master_key(
            Some(
                &std::env::var("ENCRYPTION_MASTER_KEY")
                    .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into()),
            ),
            false,
        )
        .unwrap(),
    );
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let reader = token(&pool, &key, &["PROCESS_CONFIG_ACCESS"]).await;
    let editor = token(&pool, &key, &["PROCESS_CONFIG_EDIT"]).await;
    let outsider = token(&pool, &key, &[]).await;
    let process_admin = token(&pool, &key, &["PROCESS_ADMIN"]).await;
    let catalogue_admin = token(&pool, &key, &["PROCESS_ADMIN", "AGENT_MANAGE_ALL"]).await;
    let host = "https://galaris.example.invalid/";
    let app = super::engine_settings(host.into())
        .merge(external_discovery::routes(
            vec![DefinitionDiscovery {
                service_code: SERVICE_CODE,
                discover: discover_definitions,
            }],
            host.into(),
        ))
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: CancellationToken::new(),
        });
    let server = start(app).await;
    let (provider, remote) = provider().await;
    crate::core::tls::install_default();
    let builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8));
    let client = builder.build().unwrap();
    let settings = format!("{}/api/n8n/settings", server.url);
    let test = format!("{}/api/n8n/test", server.url);
    let discoveries = format!(
        "{}/api/processes/definitions/sync?service_code=n8n",
        server.url
    );
    assert_eq!(
        client.get(&settings).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client.post(&test).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&settings)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for unauthorized in [&reader, &outsider] {
        assert_eq!(
            client
                .post(&test)
                .bearer_auth(unauthorized)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let defaults = client
        .get(&settings)
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        defaults,
        json!({"galaris_base_url":"https://galaris.example.invalid"})
    );

    let base = "PROCESS_N8N_BASE_URL";
    let api_key = "PROCESS_N8N_API_TOKEN";
    let language = "DEFAULT_LANGUAGE";
    let original = params::stored_values_in(&pool, &[base, api_key, language])
        .await
        .unwrap();
    set_param(&pool, base, Some("")).await;
    set_param(&pool, api_key, Some("")).await;
    assert_eq!(probe(&client, &test, &editor).await["code"], "missing_url");
    set_param(&pool, base, Some(&format!("{}/n8n", provider.url))).await;
    assert_eq!(
        probe(&client, &test, &editor).await["code"],
        "missing_api_key"
    );
    assert!(remote.lock().await.requests.is_empty());
    set_param(&pool, api_key, Some(&encryption.encrypt(KEY))).await;
    set_param(&pool, language, Some("fr")).await;
    assert_eq!(
        probe(&client, &test, &editor).await,
        json!({"ok":true,"code":"healthy","message":"API n8n disponible ; 2 workflow(s) découvert(s)."})
    );
    let request_count = remote.lock().await.requests.len();
    for token in [&editor, &process_admin] {
        assert_eq!(
            client
                .post(&discoveries)
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(remote.lock().await.requests.len(), request_count);
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.process_definitions")
            .fetch_one(&pool)
    };
    let before = count().await.unwrap();
    let catalogue = client
        .post(&discoveries)
        .bearer_auth(&catalogue_admin)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        catalogue,
        json!([
            {"engine_process_id":"first","label":"Same name","description":null,"active":true},
            {"engine_process_id":"second","label":"Same name","description":null,"active":false},
        ])
    );
    assert_eq!(count().await.unwrap(), before);
    remote.lock().await.definition_status = Some(StatusCode::UNAUTHORIZED);
    assert_eq!(
        probe(&client, &test, &editor).await,
        json!({"ok":false,"code":"unauthorized","message":""})
    );
    remote.lock().await.definition_status = Some(StatusCode::FOUND);
    assert_eq!(
        probe(&client, &test, &editor).await,
        json!({"ok":false,"code":"invalid_response","message":""})
    );
    assert!(
        remote
            .lock()
            .await
            .requests
            .iter()
            .all(|(method, uri, _, _)| *method == Method::GET
                && uri.starts_with("/n8n/api/v1/workflows"))
    );
    for name in [base, api_key, language] {
        if let Some(value) = original.get(name) {
            set_param(&pool, name, value.as_deref()).await;
        } else {
            sqlx::query("DELETE FROM public.params WHERE name=$1")
                .bind(name)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
}

async fn set_param(pool: &PgPool, name: &str, value: Option<&str>) {
    sqlx::query("INSERT INTO public.params(name,value) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(name).bind(value).execute(pool).await.unwrap();
}

async fn probe(client: &reqwest::Client, url: &str, token: &str) -> Value {
    client
        .post(url)
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn token(pool: &PgPool, key: &str, privileges: &[&str]) -> String {
    let code = format!("n8n-fixture-{}", Uuid::new_v4());
    let email = format!("{code}@example.invalid");
    let (user, role): (i32, i32) = sqlx::query_as(
        "WITH usr AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id),
              role AS (INSERT INTO public.roles(code) VALUES($2) RETURNING id),
              assignment AS (INSERT INTO public.assignments(user_id,role_id,is_default) SELECT usr.id,role.id,true FROM usr,role),
              rl_priv AS (INSERT INTO public.role_privileges(role_id,privilege_id)
                  SELECT role.id,p.id FROM role,public.privileges p WHERE p.code=ANY($3))
         SELECT usr.id,role.id FROM usr,role",
    ).bind(&email).bind(&code).bind(privileges).fetch_one(pool).await.unwrap();
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}
