//! Management operations for the same personal subscription used by inference.
use std::time::Duration;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::form_urlencoded::Serializer;

use super::oauth::{CLIENT_ID, CODEX_BASE, TOKEN_URL};
use super::{load_session, refresh_after_rejection};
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
const ACTIVE: &str =
    "p.id=$1 AND ($2::integer IS NULL OR p.user_id=$2) AND p.catalog_code='openai-codex'
    AND p.provider_type='openai_codex' AND p.base_url=$3 AND p.deleted_at IS NULL
    AND p.is_active AND p.subscription_acknowledged
    AND EXISTS (SELECT FROM public.users u WHERE u.id=p.user_id AND u.is_active)";

#[derive(Serialize, Deserialize)]
struct Challenge {
    provider_id: i32,
    owner_id: i32,
    actor_id: i32,
    auth_id: String,
    user_code: String,
    expires_at: i64,
    provider_revision: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct DevicePoll {
    device_auth_id: String,
    user_code: String,
}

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

fn expired() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "The device challenge is invalid or expired",
    )
}

async fn revision(
    state: &AppState,
    id: i32,
    owner: Option<i32>,
) -> Result<(i32, Option<DateTime<Utc>>), ApiError> {
    sqlx::query_as(&format!(
        "SELECT p.user_id,p.updated_at FROM public.llm_providers p WHERE {ACTIVE}"
    ))
    .bind(id)
    .bind(owner)
    .bind(CODEX_BASE)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(denied)
}

fn required_text<'a>(row: &'a Value, field: &str) -> Result<&'a str, ApiError> {
    row[field]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream("ChatGPT returned an incomplete device response"))
}

pub(crate) async fn start(state: &AppState, id: i32, actor: i32) -> Result<Value, ApiError> {
    let encryption = encryption(state)?;
    let (owner, revision) = revision(state, id, None).await?;
    let payload = request_json(
        client()?
            .post(format!("{AUTH}/api/accounts/deviceauth/usercode"))
            .timeout(TIMEOUT)
            .json(&json!({"client_id":CLIENT_ID})),
    )
    .await?;
    let user_code = required_text(&payload, "user_code")?;
    let auth_id = required_text(&payload, "device_auth_id")?;
    let interval = number(&payload["interval"]).unwrap_or(5.0).clamp(3.0, 60.0) as i64;
    let expires_in = number(&payload["expires_in"])
        .unwrap_or(900.0)
        .clamp(60.0, 1800.0) as i64;
    let challenge = Challenge {
        provider_id: id,
        owner_id: owner,
        actor_id: actor,
        auth_id: auth_id.into(),
        user_code: user_code.into(),
        expires_at: Utc::now().timestamp() + expires_in,
        provider_revision: revision,
    };
    let challenge = serde_json::to_string(&challenge).map_err(|_| ApiError::internal())?;
    // The browser treats device_auth_id as opaque. Bind it to the provider and
    // owner before it can be used to replace a rotating account credential.
    Ok(json!({
        "verification_uri":format!("{AUTH}/codex/device"),"user_code":user_code,
        "device_auth_id":encryption.encrypt(&challenge),"interval":interval,"expires_in":expires_in,
    }))
}

pub(crate) async fn poll(
    state: &AppState,
    id: i32,
    actor: i32,
    role: Option<i32>,
    payload: DevicePoll,
) -> Result<Value, ApiError> {
    let encryption = encryption(state)?;
    if payload.device_auth_id.len() > 8000 || payload.user_code.len() > 128 {
        return Err(expired());
    }
    let plain = encryption
        .decrypt(&payload.device_auth_id)
        .map_err(|_| expired())?;
    let challenge: Challenge = serde_json::from_str(&plain).map_err(|_| expired())?;
    if challenge.provider_id != id
        || challenge.actor_id != actor
        || challenge.user_code != payload.user_code
        || challenge.expires_at <= Utc::now().timestamp()
        || revision(state, id, Some(challenge.owner_id)).await?.1 != challenge.provider_revision
    {
        return Err(expired());
    }

    let client = client()?;
    let response = client
        .post(format!("{AUTH}/api/accounts/deviceauth/token"))
        .timeout(TIMEOUT)
        .json(&json!({"device_auth_id":challenge.auth_id,"user_code":challenge.user_code}))
        .send()
        .await
        .map_err(|_| upstream("ChatGPT device authorization is unavailable"))?;
    match response.status().as_u16() {
        403 | 404 => return Ok(json!({"status":"pending","oauth_connected":false})),
        429 => {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "ChatGPT is rate limiting device authorization",
            ));
        }
        200 => (),
        _ => return Err(expired()),
    }

    let authorization = read_json(response).await?;
    let body = Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", required_text(&authorization, "authorization_code")?)
        .append_pair("redirect_uri", &format!("{AUTH}/deviceauth/callback"))
        .append_pair("client_id", CLIENT_ID)
        .append_pair(
            "code_verifier",
            required_text(&authorization, "code_verifier")?,
        )
        .finish();
    let mut tx = state.pool.begin().await?;
    if !crate::core::authorize::lock_any(&mut tx, actor, role, &["LLM_PROVIDER_EDIT"]).await? {
        return Err(denied());
    }
    let current: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(&format!(
        "SELECT p.updated_at FROM public.llm_providers p WHERE {ACTIVE} FOR UPDATE"
    ))
    .bind(id)
    .bind(challenge.owner_id)
    .bind(CODEX_BASE)
    .fetch_optional(&mut *tx)
    .await?;
    if current != Some(challenge.provider_revision)
        || challenge.expires_at <= Utc::now().timestamp()
    {
        return Err(expired());
    }
    let tokens = request_json(
        client
            .post(TOKEN_URL)
            .timeout(TIMEOUT)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body),
    )
    .await?;
    let access = required_text(&tokens, "access_token")?;
    let now = Utc::now();
    let expires_at = super::oauth::jwt_claims(access)
        .and_then(|claims| claims["exp"].as_f64())
        .or_else(|| {
            number(&tokens["expires_in"])
                .filter(|n| *n > 0.0)
                .map(|seconds| now.timestamp() as f64 + seconds)
        });
    let credentials = json!({
        "access_token":access,"refresh_token":tokens["refresh_token"].as_str().unwrap_or("").trim(),
        "expires_at":expires_at,"last_refresh":now.to_rfc3339(),"source":"device-code",
    });
    let encoded = encryption.encrypt(&credentials.to_string());
    sqlx::query("UPDATE public.llm_providers SET oauth_credentials=$2, updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1")
        .bind(id).bind(encoded).bind(actor).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(json!({"status":"connected","oauth_connected":true}))
}

pub(crate) async fn disconnect(state: &AppState, id: i32, actor: i32) -> Result<(), ApiError> {
    let result = sqlx::query(
        "UPDATE public.llm_providers SET oauth_credentials=NULL,updated_at=clock_timestamp(),updated_by=$2
        WHERE id=$1 AND catalog_code='openai-codex' AND deleted_at IS NULL",
    ).bind(id).bind(actor).execute(&state.pool).await?;
    if result.rows_affected() != 1 {
        return Err(denied());
    }
    Ok(())
}

async fn get(
    state: &AppState,
    id: i32,
    owner: Option<i32>,
    endpoint: &str,
    models: bool,
) -> Result<Value, ApiError> {
    let owner = owner.ok_or_else(denied)?;
    let client = client()?;
    let encryption = encryption(state)?;
    let session = load_session(&state.pool, &client, encryption, id, owner, true)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Connect the ChatGPT subscription again",
            )
        })?;
    let rejected = session.rejected_credential_binding();
    let mut endpoint = reqwest::Url::parse(endpoint).map_err(|_| ApiError::internal())?;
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
    read_json(response).await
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
