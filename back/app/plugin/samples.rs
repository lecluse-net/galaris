//! Development checkout samples are not signed releases. Only the three fixed
//! sample directories are consulted, regardless of the requested plugin code.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tokio::io::AsyncReadExt;

use super::{manifest, provider::ProviderPolicy};

#[derive(Deserialize, Serialize)]
struct SampleManifest {
    code: String,
    version: String,
    label: manifest::Labels,
    description: manifest::Labels,
    contributions: Vec<Contribution>,
}

#[derive(Deserialize, Serialize)]
struct Contribution {
    family: String,
    code: String,
    label: manifest::Labels,
    contract_version: u32,
}

const SAMPLES: [(&str, &str, Option<&str>); 3] = [
    ("drawing", "documents", None),
    (
        "rest",
        "rest",
        Some("http://127.0.0.1:8000/api/plugin-samples/rest"),
    ),
    (
        "mcp",
        "mcp",
        Some("http://127.0.0.1:8000/api/plugin-samples/mcp/"),
    ),
];

async fn read(path: std::path::PathBuf) -> Option<Vec<u8>> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
        .ok()?;
    if !file.metadata().await.ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(524289).read_to_end(&mut bytes).await.ok()?;
    (bytes.len() <= 524288).then_some(bytes)
}

pub(super) async fn get(policy: &ProviderPolicy, code: &str) -> Option<Value> {
    if !policy.is_dev {
        return None;
    }
    let (name, target, endpoint) = SAMPLES
        .into_iter()
        .find(|(name, _, _)| code.strip_prefix("sample.") == Some(*name))?;
    let raw = read(policy.sample_directory.join(name).join("manifest.json")).await?;
    let manifest: SampleManifest = serde_json::from_slice(&raw).ok()?;
    if manifest.code != code || manifest::version(&manifest.version).is_none() {
        return None;
    }
    Some(json!({
        "source": "development_sample", "target":target, "endpoint":endpoint,
        "manifest": manifest, "active": true,
    }))
}

pub(super) async fn inventory(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
) -> Result<BTreeMap<String, Value>, sqlx::Error> {
    let mut entries = BTreeMap::new();
    if policy.is_dev {
        let disabled: Vec<String> = sqlx::query_scalar(
            "SELECT code FROM public.plugin_development_samples WHERE NOT active",
        )
        .fetch_all(db)
        .await?;
        for (name, _, _) in SAMPLES {
            let code = format!("sample.{name}");
            if let Some(mut item) = get(policy, &code).await {
                item["active"] = Value::Bool(!disabled.contains(&code));
                entries.insert(code, item);
            }
        }
    }
    Ok(entries)
}

pub(super) async fn presets(policy: &ProviderPolicy) -> Vec<Value> {
    let mut presets = Vec::new();
    for (name, _, endpoint) in SAMPLES {
        let Some(endpoint) = endpoint else { continue };
        let plugin = format!("sample.{name}");
        let Some(sample) = get(policy, &plugin).await else {
            continue;
        };
        let Some(version) = sample["manifest"]["version"].as_str() else {
            continue;
        };
        let code = format!("sample-{name}");
        let Some(data) = read(
            policy
                .sample_directory
                .join(name)
                .join(format!("services/{code}.yaml")),
        )
        .await
        else {
            continue;
        };
        if let Some((mut definition, _)) =
            super::presets::parse(&data, &code, &plugin, version, &[])
        {
            if let Some(url) = definition.pointer_mut("/connection_schema/params/url")
                && url.is_object()
            {
                url["default"] = Value::String(endpoint.to_owned());
                presets.push(definition);
            }
        }
    }
    presets
}

use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get as http_get, post},
};

pub(super) fn routes() -> Router<crate::core::http::AppState> {
    Router::new()
        .route("/api/plugin-samples/rest/status", http_get(status))
        .route("/api/plugin-samples/storage/note.txt", http_get(note))
        .route("/api/plugin-samples/provider/v1/models", http_get(models))
        .route(
            "/api/plugin-samples/provider/v1/chat/completions",
            post(completion),
        )
        .route("/api/plugin-samples/mcp/", post(mcp))
}

fn authenticate(headers: &HeaderMap) -> Result<(), StatusCode> {
    if headers
        .get("authorization")
        .is_some_and(|value| value == "Bearer sample-token")
    {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn status(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    authenticate(&headers)?;
    Ok(Json(json!({"value":"sample-ok"})))
}

async fn note(headers: HeaderMap) -> Result<&'static str, StatusCode> {
    authenticate(&headers)?;
    Ok("sample-ok\n")
}

async fn models(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    authenticate(&headers)?;
    Ok(Json(
        json!({"object":"list","data":[{"id":"sample-model","object":"model","created":0,"owned_by":"sample"}]}),
    ))
}

async fn completion(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    authenticate(&headers)?;
    Ok(Json(json!({
        "id":"sample-completion","object":"chat.completion","created":0,"model":"sample-model",
        "choices":[{"index":0,"message":{"role":"assistant","content":"sample-ok"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
    })))
}

async fn mcp(Json(request): Json<Value>) -> Response {
    let Some(method) = request["method"]
        .as_str()
        .filter(|_| request["jsonrpc"] == "2.0")
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(id) = request.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match method {
        "initialize" => json!({
            "protocolVersion":"2025-06-18","capabilities":{"tools":{}},
            "serverInfo":{"name":"Sample MCP","version":"1.0.0"}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools":[{
            "name":"sample_value","description":"Return a synthetic value.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
            "annotations":{"readOnlyHint":true}
        }]}),
        "tools/call" if request["params"]["name"] == "sample_value" => {
            json!({"content":[{"type":"text","text":"sample-ok"}]})
        }
        _ => return Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method or tool"}})).into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
