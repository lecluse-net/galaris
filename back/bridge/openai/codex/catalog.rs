//! Management operations for the same personal subscription used by inference.
use std::time::Duration;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use url::form_urlencoded::Serializer;

use super::oauth::{CLIENT_ID, CODEX_BASE, TOKEN_URL};
use super::refresh_after_rejection;
use crate::{
    app::llm::provider_resources::{
        client, directional, number, read_json, request_json, resource, upstream,
    },
    core::{
        http::{ApiError, AppState},
        params::crypto::Encryption,
    },
};

const AUTH: &str = "https://auth.openai.com";
const TIMEOUT: Duration = Duration::from_secs(20);
mod device;
#[cfg(test)]
pub(crate) use device::local_issuer;
pub(crate) use device::{DevicePoll, DeviceStart, disconnect, poll, start};
fn encryption(state: &AppState) -> Result<&Encryption, ApiError> {
    state.encryption.as_deref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Credential encryption is unavailable",
        )
    })
}

fn denied() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "An active ChatGPT subscription with an acknowledged owner is required",
    )
}

async fn get(
    state: &AppState,
    id: i32,
    owner: Option<i32>,
    endpoint: &str,
    models: bool,
) -> Result<Value, ApiError> {
    if models && owner.is_none() {
        return Err(denied());
    }
    let client = client()?;
    let encryption = encryption(state)?;
    let session = super::oauth::load_with_issuer(
        &state.pool,
        &client,
        encryption,
        id,
        owner,
        true,
        &device::endpoint(TOKEN_URL),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Connect the ChatGPT subscription again",
        )
    })?;
    let rejected = session.rejected_credential_binding();
    let mut revision = session.credential_revision();
    let mut endpoint =
        reqwest::Url::parse(&device::endpoint(endpoint)).map_err(|_| ApiError::internal())?;
    if models {
        endpoint
            .query_pairs_mut()
            .append_pair("client_version", "1.0.0");
    }
    let request = |session: super::CodexSession| {
        let (token, account) = session.into_credentials();
        let mut req = client
            .get(endpoint.clone())
            .bearer_auth(token)
            .header("originator", "codex_cli_rs")
            .timeout(TIMEOUT);
        if let Some(account) = account {
            req = req.header("ChatGPT-Account-Id", account);
        }
        req
    };
    let mut response = request(session)
        .send()
        .await
        .map_err(|_| upstream("The ChatGPT subscription is unavailable"))?;
    if response.status().as_u16() == 401
        && let Some(rejected) = rejected
    {
        let session = refresh_after_rejection(&state.pool, &client, encryption, rejected)
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "Connect the ChatGPT subscription again",
                )
            })?;
        revision = session.credential_revision();
        response = request(session)
            .send()
            .await
            .map_err(|_| upstream("The ChatGPT subscription is unavailable"))?;
    }
    if !response.status().is_success() {
        let status = match response.status().as_u16() {
            401 => StatusCode::UNAUTHORIZED,
            403 => StatusCode::FORBIDDEN,
            429 => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
        return Err(ApiError::new(
            status,
            "ChatGPT rejected the subscription request",
        ));
    }
    let result = read_json(response).await?;
    if super::oauth::session_revision(&mut *state.pool.acquire().await?, id, owner)
        .await
        .map_err(|_| denied())?
        != revision
    {
        return Err(denied());
    }
    Ok(result)
}

pub(crate) async fn models(
    state: &AppState,
    id: i32,
    owner: Option<i32>,
) -> Result<Vec<Value>, ApiError> {
    let payload = get(state, id, owner, &format!("{CODEX_BASE}/models"), true).await?;
    let mut data = Vec::new();
    for row in payload["models"]
        .as_array()
        .ok_or_else(|| upstream("Invalid ChatGPT model catalog"))?
    {
        let Some(id) = row["slug"]
            .as_str()
            .or_else(|| row["id"].as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if row["visibility"]
            .as_str()
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "hide" | "hidden"))
        {
            continue;
        }
        let name = row["display_name"]
            .as_str()
            .or_else(|| row["name"].as_str())
            .unwrap_or(id);
        let mut model = resource(id, name, "model", "provider");
        model["context_length"] = json!(row["context_window"].as_i64().filter(|n| *n > 0));
        model["description"] = json!(row["description"].as_str());
        let inputs = if row["supports_image_input"] == true || row["supports_vision"] == true {
            json!(["text", "image"])
        } else {
            json!(["text"])
        };
        model["modalities"] = directional(&inputs, &json!(["text"]), false);
        model["known_modalities"] = json!(["input_text", "input_image", "output_text"]);
        let rank = row["priority"].as_i64().unwrap_or(10_000);
        let fast = if let Some(tiers) = row.get("service_tiers") {
            tiers.as_array().is_some_and(|tiers| {
                tiers
                    .iter()
                    .any(|tier| matches!(tier["id"].as_str(), Some("fast" | "priority")))
            })
        } else {
            row["additional_speed_tiers"]
                .as_array()
                .is_some_and(|tiers| tiers.iter().any(|tier| tier == "fast"))
        };
        if fast {
            let mut variant = model.clone();
            variant["id"] = json!(format!("{id}:fast"));
            variant["name"] = json!(format!("{name} Fast"));
            data.push((rank, variant));
        }
        data.push((rank, model));
    }
    data.sort_by(|(left_rank, left), (right_rank, right)| {
        left_rank
            .cmp(right_rank)
            .then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
    });
    Ok(data.into_iter().map(|(_, model)| model).collect())
}

pub(crate) async fn quota(
    state: &AppState,
    id: i32,
    owner: Option<i32>,
) -> Result<Value, ApiError> {
    let payload = get(
        state,
        id,
        owner,
        "https://chatgpt.com/backend-api/wham/usage",
        false,
    )
    .await?;
    let mut windows = Vec::new();
    for name in ["primary", "secondary"] {
        let window = &payload["rate_limit"][format!("{name}_window")];
        if let Some(used) = window["used_percent"]
            .as_f64()
            .filter(|p| (0.0..=100.0).contains(p))
        {
            let seconds = window["limit_window_seconds"].as_i64().filter(|n| *n > 0);
            let reset = window["reset_at"]
                .as_i64()
                .and_then(|ts| DateTime::from_timestamp(ts, 0));
            windows.push(
                json!({"name":name,"used_percent":used,"window_seconds":seconds,
                "resets_at":reset,"used":null,"limit":null,"remaining":null,"unit":"credits"}),
            );
        }
    }
    if payload["credits"]["unlimited"] != true
        && let Some(remaining) = number(&payload["credits"]["balance"]).filter(|n| *n >= 0.0)
    {
        windows.push(
            json!({"name":"credits","used_percent":null,"window_seconds":null,
            "resets_at":null,"used":null,"limit":null,"remaining":remaining,"unit":"credits"}),
        );
    }
    Ok(json!({"windows":windows,"scope":"account","checked_at":Utc::now()}))
}
