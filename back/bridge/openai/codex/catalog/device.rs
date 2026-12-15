//! Authorize each device step against the current browser session and account.
//! Store only the challenge digest using the same JSON fields as the Python
//! device service, so replacement and disconnect invalidate older codes.

use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;

use super::*;
use crate::core::{authorize, user::Actor};

#[cfg(test)]
tokio::task_local! {
    static ISSUER: std::net::SocketAddr;
}

#[cfg(test)]
pub(crate) async fn local_issuer(
    address: std::net::SocketAddr,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    assert!(address.ip().is_loopback());
    ISSUER.scope(address, next.run(request)).await
}

pub(super) fn endpoint(url: &str) -> String {
    #[cfg(test)]
    if let Ok(local) = ISSUER.try_with(|address| {
        format!(
            "http://{address}{}",
            url.strip_prefix(AUTH)
                .or_else(|| url.strip_prefix("https://chatgpt.com"))
                .unwrap()
        )
    }) {
        return local;
    }
    url.to_owned()
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceStart {
    pub on_behalf_of: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DevicePoll {
    device_auth_id: String,
    user_code: String,
    pub on_behalf_of: Option<i32>,
}

#[derive(sqlx::FromRow, PartialEq)]
struct Account {
    user_id: Option<i32>,
    updated_at: Option<DateTime<Utc>>,
    oauth_device_challenge: Option<Value>,
}

fn digest(id: &str, code: &str) -> String {
    hex::encode(Sha256::digest(format!("{id}\0{code}")))
}

fn delegation(actor: i32, owner: Option<i32>) -> Value {
    owner.map_or(Value::Null, |owner| json!({"actor":actor,"owner":owner}))
}

async fn account(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    actor: &Actor,
    headers: &HeaderMap,
    owner: Option<i32>,
) -> Result<Account, ApiError> {
    actor.lock_web_session(tx, headers).await?;
    let user = actor.user.id;
    if owner.is_some_and(|id| id <= 0 || id == user) {
        return Err(expired());
    }
    let editor = authorize::lock_any(tx, user, actor.role_id, &["LLM_PROVIDER_EDIT"]).await?;
    sqlx::query_as(
        "SELECT user_id, updated_at, oauth_device_challenge FROM public.llm_providers p
        WHERE id=$1 AND catalog_code='openai-codex' AND provider_type='openai_codex'
          AND rtrim(base_url,'/')=$2 AND deleted_at IS NULL
          AND (user_id IS NULL OR EXISTS (SELECT FROM users WHERE id=p.user_id AND is_active))
          AND ( ($3::integer IS NULL AND subscription_acknowledged AND
               ((user_id=$4 AND is_active) OR (user_id IS NULL AND chatgpt_configured AND $5)))
             OR ($5 AND user_id=$3 AND (chatgpt_configured OR is_active OR subscription_acknowledged
                    OR NULLIF(oauth_credentials,'') IS NOT NULL)) )
        FOR UPDATE",
    )
    .bind(id)
    .bind(CODEX_BASE)
    .bind(owner)
    .bind(user)
    .bind(editor)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(denied)
}

impl DevicePoll {
    fn verify(&self, actor: i32, account: &Account) -> Result<(), ApiError> {
        let challenge = account
            .oauth_device_challenge
            .as_ref()
            .ok_or_else(expired)?;
        if challenge["actor"] != actor
            || challenge["delegation"] != delegation(actor, self.on_behalf_of)
            || challenge["expires"]
                .as_f64()
                .is_none_or(|expires| expires <= Utc::now().timestamp_millis() as f64 / 1000.0)
            || !challenge["digest"].as_str().is_some_and(|expected| {
                bool::from(
                    expected
                        .as_bytes()
                        .ct_eq(digest(&self.device_auth_id, &self.user_code).as_bytes()),
                )
            })
        {
            return Err(expired());
        }
        Ok(())
    }
}
fn expired() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "The device challenge is invalid or expired",
    )
}

fn required_text<'a>(row: &'a Value, field: &str) -> Result<&'a str, ApiError> {
    row[field]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream("ChatGPT returned an incomplete device response"))
}

pub(crate) async fn start(
    state: &AppState,
    id: i32,
    actor: &Actor,
    headers: &HeaderMap,
    owner: Option<i32>,
) -> Result<Value, ApiError> {
    encryption(state)?;
    let mut tx = state.pool.begin().await?;
    let before = account(&mut tx, id, actor, headers, owner).await?;
    tx.commit().await?;
    let payload = request_json(
        client()?
            .post(endpoint(&format!(
                "{AUTH}/api/accounts/deviceauth/usercode"
            )))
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
    let mut tx = state.pool.begin().await?;
    if before != account(&mut tx, id, actor, headers, owner).await? {
        return Err(expired());
    }
    let challenge = json!({"actor":actor.user.id,"digest":digest(auth_id,user_code),"expires":Utc::now().timestamp()+expires_in,"delegation":delegation(actor.user.id,owner)});
    sqlx::query("UPDATE public.llm_providers SET oauth_device_challenge=$2,updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1")
        .bind(id).bind(challenge).bind(actor.user.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(json!({
        "verification_uri":format!("{AUTH}/codex/device"),"user_code":user_code,
        "device_auth_id":auth_id,"interval":interval,"expires_in":expires_in,
    }))
}

pub(crate) async fn poll(
    state: &AppState,
    id: i32,
    actor: &Actor,
    headers: &HeaderMap,
    payload: DevicePoll,
) -> Result<Value, ApiError> {
    let encryption = encryption(state)?;
    if payload.device_auth_id.len() > 8000 || payload.user_code.len() > 128 {
        return Err(expired());
    }
    let mut tx = state.pool.begin().await?;
    let before = account(&mut tx, id, actor, headers, payload.on_behalf_of).await?;
    payload.verify(actor.user.id, &before)?;
    tx.commit().await?;
    let client = client()?;
    let response = client
        .post(endpoint(&format!("{AUTH}/api/accounts/deviceauth/token")))
        .timeout(TIMEOUT)
        .json(&json!({"device_auth_id":payload.device_auth_id,"user_code":payload.user_code}))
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
    let tokens = request_json(
        client
            .post(endpoint(TOKEN_URL))
            .timeout(TIMEOUT)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body),
    )
    .await?;
    let access = required_text(&tokens, "access_token")?;
    let now = Utc::now();
    let expires_at = super::super::oauth::jwt_claims(access)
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
    let mut tx = state.pool.begin().await?;
    let current = account(&mut tx, id, actor, headers, payload.on_behalf_of).await?;
    payload.verify(actor.user.id, &current)?;
    if current != before {
        return Err(expired());
    }
    let encoded = encryption.encrypt(&credentials.to_string());
    sqlx::query("UPDATE public.llm_providers SET oauth_credentials=$2, oauth_device_challenge=NULL, subscription_acknowledged=true, is_active=true, updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1")
        .bind(id).bind(encoded).bind(actor.user.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(json!({"status":"connected","oauth_connected":true}))
}

pub(crate) async fn disconnect(
    tx: &mut sqlx::PgConnection,
    id: i32,
    actor: i32,
    editor: bool,
) -> Result<(), ApiError> {
    let result = sqlx::query(
        "UPDATE public.llm_providers SET oauth_credentials=NULL,oauth_device_challenge=NULL,updated_at=clock_timestamp(),updated_by=$2
        WHERE id=$1 AND catalog_code='openai-codex' AND deleted_at IS NULL AND (user_id=$2 OR (user_id IS NULL AND chatgpt_configured AND $3))",
    ).bind(id).bind(actor).bind(editor).execute(tx).await?;
    if result.rows_affected() != 1 {
        return Err(denied());
    }
    Ok(())
}
