//! Only a bound, already-authorized MCP grant can rotate its credentials.
//! No tool request or human session locks are held during token exchange.
use super::*;
use sqlx::Connection;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Client, Method, StatusCode,
    header::{self, HeaderMap},
};
use std::time::Duration;

impl Lease {
    pub(crate) async fn refresh(&self, pool: &PgPool, key: &Encryption) -> Option<()> {
        if self.live() {
            return Some(());
        }
        // Serialize only refreshers of this exact grant, including other
        // workers. A dedicated session drops the advisory lock on cancellation
        // and never returns it to the pool. Reconnection and revocation remain
        // independent of a provider that has stopped responding.
        let mut db = PgConnection::connect_with(&pool.connect_options()).await.ok()?;
        let owner = Sha256::new()
            .chain_update(b"galaris:mcp:refresh:")
            .chain_update(self.connection.to_be_bytes())
            .chain_update(self.saved.as_bytes())
            .finalize();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(i64::from_be_bytes(owner[..8].try_into().ok()?))
            .execute(&mut db).await.ok()?;
        let current=sqlx::query_scalar::<_,String>("SELECT o.\"grant\" FROM public.connection_oauth o
            JOIN public.connections c ON c.id=o.connection_id AND c.active
            JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
            WHERE o.connection_id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND o.\"grant\" IS NOT NULL")
            .bind(self.connection).bind(self.agent).bind(self.service).fetch_optional(&mut db).await.ok()??;
        if current != self.saved {
            return Some(());
        }
        let mut grant: Value = serde_json::from_str(&key.decrypt(&current).ok()?).ok()?;
        let next = exchange(&grant).await?;
        if next.is_null() {
            grant["token"] = Value::Null;
        } else {
            let expiry = if next["expires_in"].is_null() {
                Value::Null
            } else {
                let lifetime = next["expires_in"].as_i64().filter(|v| *v >= 0)?;
                Value::from(chrono::Utc::now().timestamp().checked_add(lifetime)?)
            };
            let mut token = next;
            if token["refresh_token"].as_str().is_none_or(str::is_empty) {
                token["refresh_token"] = grant["token"]["refresh_token"].clone()
            }
            grant["token"] = token;
            grant["token_expires_at"] = expiry;
        }
        let updated = sqlx::query(
            r#"UPDATE public.connection_oauth o SET "grant"=$2
               FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
               WHERE o.connection_id=$1 AND o."grant"=$3 AND c.id=o.connection_id
                 AND c.active AND c.agent_id=$4 AND c.service_id=$5 AND a.deleted_at IS NULL"#,
        )
        .bind(self.connection)
        .bind(key.encrypt(&grant.to_string()))
        .bind(current)
        .bind(self.agent)
        .bind(self.service)
        .execute(&mut db)
        .await.ok()?;
        (updated.rows_affected() == 1).then_some(())
    }
}

fn encode(value: &str) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) {
            result.push(char::from(byte))
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
}

pub(in crate::app::connection) async fn request_grant(
    grant: &Value,
    arguments: &[(&str, &str)],
) -> Option<reqwest::Response> {
    let address = grant["server_url"].as_str()?;
    let origin = Url::parse(address).ok()?.origin();
    let url = Url::parse(grant["token_endpoint"].as_str()?).ok()?;
    if !(url.scheme() == "https"
        || url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let client = &grant["client"];
    let id = client["client_id"].as_str().filter(|s| !s.is_empty())?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let body = {
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in arguments {
            params.append_pair(name, value);
        }
        params.append_pair("client_id", id).append_pair(
            "resource",
            grant["resource_url"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(address),
        );
        if let Some(secret) = client["client_secret"].as_str().filter(|v| !v.is_empty()) {
            match client["token_endpoint_auth_method"].as_str()? {
                "client_secret_post" => {
                    params.append_pair("client_secret", secret);
                }
                "client_secret_basic" => {
                    let value = STANDARD.encode(format!("{}:{}", encode(id), encode(secret)));
                    let mut authorization =
                        HeaderValue::from_str(&format!("Basic {value}")).ok()?;
                    authorization.set_sensitive(true);
                    headers.insert(header::AUTHORIZATION, authorization);
                }
                _ => return None,
            }
        }
        params.finish().into_bytes()
    };
    let timeout = Duration::from_secs(8);
    let response = if url.origin() == origin {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout)
            .build()
            .ok()?
            .post(url)
            .headers(headers)
            .body(body)
            .send()
            .await
            .ok()?
    } else {
        crate::core::outbound_https::send(
            Method::POST,
            url,
            headers,
            Some(body),
            Duration::from_secs(3),
            timeout,
        )
        .await
        .ok()?
    };
    Some(response)
}

async fn exchange(grant: &Value) -> Option<Value> {
    let refresh = grant["token"]["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    let mut response = request_grant(
        grant,
        &[("grant_type", "refresh_token"), ("refresh_token", refresh)],
    )
    .await?;
    match response.status() {
        StatusCode::OK => (),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST => {
            return Some(Value::Null);
        }
        _ => return None,
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let token: Value = serde_json::from_slice(&bytes).ok()?;
    if !token["token_type"].as_str()?.eq_ignore_ascii_case("bearer")
        || token["access_token"].as_str()?.is_empty()
    {
        return None;
    }
    Some(token)
}
