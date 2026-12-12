//! MCP OAuth discovery, registration and proof-key negotiation. The first
//! successful method owns the single pending slot. Never retry transport errors.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Method, Response, header};
use sha2::{Digest, Sha256};
use std::time::Duration;

use super::calendar_oauth::{random, redirect_uri};

const DEVICE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const RELAY: &str = "http://127.0.0.1:3334/oauth/callback";

async fn request(server: &Url, url: Url, payload: Option<&Value>) -> Result<Response, ApiError> {
    let timeout = Duration::from_secs(8);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json, text/event-stream"),
    );
    let method = if payload.is_some() {
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        Method::POST
    } else {
        Method::GET
    };
    let bytes = payload
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|_| invalid())?;
    if server.origin() != url.origin() {
        return crate::core::outbound_https::send(
            method,
            url,
            headers,
            bytes,
            Duration::from_secs(3),
            timeout,
        )
        .await
        .map_err(|_| unavailable());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| unavailable())?;
    let mut req = client.request(method, url).headers(headers);
    if let Some(data) = bytes {
        req = req.body(data)
    }
    req.send().await.map_err(|_| unavailable())
}

fn attribute(challenge: &str, key: &str) -> Option<String> {
    challenge.split(',').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        name.split_ascii_whitespace()
            .last()?
            .eq_ignore_ascii_case(key)
            .then(|| value.trim().trim_matches('"').to_owned())
    })
}

fn contains(values: &Value, name: &str) -> bool {
    values
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == name))
}

async fn discover(server: &Url) -> Result<(Value, String, Option<String>), ApiError> {
    // Inspect only the headers on the MCP transport, which can be a live stream.
    let response = request(server, server.clone(), None).await?;
    let challenge = response
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let mut scope = attribute(challenge, "scope");
    let mut urls = Vec::new();
    if let Some(raw) = attribute(challenge, "resource_metadata") {
        urls.push(endpoint(&raw)?)
    }
    drop(response);
    let base = server.origin().ascii_serialization();
    if server.path() != "/" {
        urls.push(endpoint(&format!(
            "{base}/.well-known/oauth-protected-resource{}",
            server.path()
        ))?);
    }
    urls.push(endpoint(&format!(
        "{base}/.well-known/oauth-protected-resource"
    ))?);
    let mut resource = server.to_string();
    let mut issuer = None;
    let scopes = |v: &Value| {
        v.as_array().map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
    };
    for url in urls {
        let reply = request(server, url, None).await?;
        if reply.status() != StatusCode::OK {
            continue;
        }
        let doc = response_body(reply).await?;
        let root = endpoint(doc["resource"].as_str().ok_or_else(invalid)?)?;
        let path = root.path().trim_end_matches('/');
        if root.origin() != server.origin()
            || root.query().is_some()
            || !(server.path().trim_end_matches('/') == path
                || server.path().starts_with(&format!("{path}/")))
        {
            return Err(invalid());
        }
        resource = root.to_string();
        issuer = Some(endpoint(
            doc["authorization_servers"][0]
                .as_str()
                .ok_or_else(invalid)?,
        )?);
        scope = scope.or_else(|| scopes(&doc["scopes_supported"]));
        break;
    }
    let mut candidates = Vec::new();
    if let Some(address) = &issuer {
        let origin = address.origin().ascii_serialization();
        let path = address.path().trim_end_matches('/');
        candidates.push(format!(
            "{origin}/.well-known/oauth-authorization-server{path}"
        ));
        candidates.push(format!("{origin}/.well-known/openid-configuration{path}"));
        if !path.is_empty() {
            candidates.push(format!("{origin}{path}/.well-known/openid-configuration"))
        }
    } else {
        candidates.push(format!("{base}/.well-known/oauth-authorization-server"))
    }
    for url in candidates {
        let reply = request(server, endpoint(&url)?, None).await?;
        if reply.status() != StatusCode::OK {
            continue;
        }
        let doc = response_body(reply).await?;
        let actual = endpoint(doc["issuer"].as_str().ok_or_else(invalid)?)?;
        if issuer.as_ref().is_some_and(|u| {
            u.as_str().trim_end_matches('/') != actual.as_str().trim_end_matches('/')
        }) {
            return Err(invalid());
        }
        for field in ["token_endpoint", "authorization_endpoint"] {
            endpoint(doc[field].as_str().ok_or_else(invalid)?)?;
        }
        scope = scope.or_else(|| scopes(&doc["scopes_supported"]));
        return Ok((doc, resource, scope));
    }
    Err(unavailable())
}

fn client(
    mut data: Value,
    default_method: &str,
    callback: Option<&str>,
    grant_type: &str,
) -> Result<Value, ApiError> {
    if !data["client_id"]
        .as_str()
        .is_some_and(|v| (1..=2048).contains(&v.len()))
    {
        return Err(invalid());
    }
    let method = data["token_endpoint_auth_method"]
        .as_str()
        .unwrap_or(default_method)
        .to_owned();
    match method.as_str() {
        "none" => data["client_secret"] = Value::Null,
        "client_secret_basic" | "client_secret_post"
            if data["client_secret"]
                .as_str()
                .is_some_and(|s| !s.is_empty()) => {}
        _ => return Err(invalid()),
    }
    data["token_endpoint_auth_method"] = json!(method);
    data["redirect_uris"] = json!(callback.map(|v| [v]));
    data["grant_types"] = json!([grant_type, "refresh_token"]);
    Ok(data)
}

async fn published(callback: Option<&str>) -> Option<Value> {
    let canonical = redirect_uri(None).ok()?;
    let base = canonical.strip_suffix("/connection/oauth-callback")?;
    let mut location = format!("{base}/api/connections/oauth/client-metadata");
    if let Some(raw) = callback.filter(|v| *v != canonical && *v != RELAY) {
        let uri = endpoint(raw).ok()?;
        let host = uri.host_str()?.trim_matches(['[', ']']);
        if !matches!(host, "localhost" | "127.0.0.1" | "::1") {
            return None;
        }
        location.push_str(&format!(
            "/loopback/{}/{host}/{}",
            uri.scheme(),
            uri.port_or_known_default()?
        ));
    }
    let url = endpoint(&location).ok()?;
    let reply = crate::core::outbound_https::send(
        Method::GET,
        url,
        HeaderMap::new(),
        None,
        Duration::from_secs(3),
        Duration::from_secs(8),
    )
    .await
    .ok()?;
    if reply.status() != StatusCode::OK {
        return None;
    }
    let doc = response_body(reply).await.ok()?;
    (doc["client_id"] == location
        && doc["client_secret"].is_null()
        && callback.is_none_or(|uri| contains(&doc["redirect_uris"], uri)))
    .then_some(doc)
}

struct Discovery {
    server: Url,
    meta: Value,
    scope: Option<String>,
    prior: Option<Value>,
    supplied: Option<Value>,
}

impl Discovery {
    async fn register(
        &self,
        callback: Option<&str>,
        rejected: &mut Option<ApiError>,
    ) -> Result<Option<Value>, ApiError> {
        *rejected = None;
        let kind = if callback.is_some() {
            "authorization_code"
        } else {
            DEVICE
        };
        let methods = &self.meta["token_endpoint_auth_methods_supported"];
        if let Some(input) = &self.supplied {
            let mode = if input["client_secret"].is_null() {
                "none"
            } else if methods.is_null() || contains(methods, "client_secret_basic") {
                "client_secret_basic"
            } else {
                "client_secret_post"
            };
            return client(input.clone(), mode, callback, kind).map(Some);
        }
        if let Some(previous) = &self.prior {
            if callback.is_none_or(|uri| contains(&previous["redirect_uris"], uri))
                && (contains(&previous["grant_types"], kind)
                    || previous["grant_types"].is_null() && callback.is_some())
                && previous["client_secret_expires_at"]
                    .as_f64()
                    .is_none_or(|at| at == 0.0 || at > now())
            {
                return Ok(Some(previous.clone()));
            }
        }
        if self.meta["client_id_metadata_document_supported"] == true {
            if let Some(doc) = published(callback).await {
                return Ok(Some(doc));
            }
        }
        let Some(address) = self.meta["registration_endpoint"].as_str() else {
            return Ok(None);
        };
        let mut body = json!({"client_name":"Galaris","grant_types":[kind]});
        if self.meta["grant_types_supported"].is_null()
            || contains(&self.meta["grant_types_supported"], "refresh_token")
        {
            body["grant_types"] = json!([kind, "refresh_token"]);
        }
        if let Some(uri) = callback {
            body["redirect_uris"] = json!([uri]);
            body["response_types"] = json!(["code"]);
        }
        if let Some(value) = &self.scope {
            body["scope"] = json!(value)
        }
        let modes = std::iter::once("none").chain(
            methods
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| matches!(*s, "client_secret_post" | "client_secret_basic")),
        );
        for mode in modes {
            body["token_endpoint_auth_method"] = json!(mode);
            let result = request(&self.server, endpoint(address)?, Some(&body)).await?;
            let status = result.status();
            if matches!(status.as_u16(), 401 | 403 | 404 | 405) {
                return Ok(None);
            }
            let data = response_body(result).await.map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Provider returned an invalid OAuth registration response (HTTP {})",
                        status.as_u16()
                    ),
                )
            })?;
            if matches!(status.as_u16(), 200 | 201) {
                if callback.is_some()
                    && !data["redirect_uris"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty())
                {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Provider returned an invalid OAuth registration response",
                    ));
                }
                return client(data, mode, callback, kind).map(Some);
            }
            match data["error"].as_str() {
                Some(
                    code @ ("invalid_client_metadata"
                    | "invalid_redirect_uri"
                    | "unsupported_grant_type"
                    | "unauthorized_client"),
                ) => {
                    // Only reflect an allow-listed machine code and our own validated callback.
                    *rejected = Some(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "OAuth registration failed for {} (HTTP {}, {code})",
                            callback.unwrap_or("device"),
                            status.as_u16()
                        ),
                    ));
                    if code == "invalid_client_metadata" {
                        continue;
                    }
                    return Ok(None);
                }
                _ => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("OAuth registration failed (HTTP {})", status.as_u16()),
                    ));
                }
            }
        }
        Ok(None)
    }
}

pub(in crate::app::connection) async fn start(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mut tx: Transaction<'_, Postgres>,
    account: Metadata,
    callback: String,
    supplied: Option<Value>,
) -> Result<Json<Value>, ApiError> {
    if !account.active {
        return Err(invalid());
    }
    let id = account.id;
    let key = secret(state)?;
    let target = resource(&mut tx, &account, key).await?;
    let previous=sqlx::query_scalar::<_,String>(
        r#"SELECT "grant" FROM public.connection_oauth WHERE connection_id=$1 AND "grant" IS NOT NULL"#)
        .bind(id).fetch_optional(&mut *tx).await?.map(|v|read::<Value>(&v,key)).transpose()?;
    tx.commit().await?;
    let server = endpoint(&target.address)?;
    let (meta, resource_url, scope) = discover(&server).await?;
    let prior = previous
        .filter(|g| bound(g, &target) && g["issuer"] == meta["issuer"])
        .map(|mut g| g["client"].take());
    let discovery = Discovery {
        server,
        meta,
        scope,
        prior,
        supplied,
    };
    let meta = &discovery.meta;
    let grants = &meta["grant_types_supported"];
    let methods = &meta["code_challenge_methods_supported"];
    let code = (methods.is_null() || contains(methods, "S256"))
        && (grants.is_null() || contains(grants, "authorization_code"));
    let device = meta["device_authorization_endpoint"].is_string()
        && (grants.is_null() || contains(grants, DEVICE));
    if !code && !device {
        return Err(invalid());
    }
    let mut choices = Vec::new();
    if code {
        choices.push(Some(callback.as_str()))
    }
    if device {
        choices.push(None)
    }
    if code && callback != RELAY {
        choices.push(Some(RELAY))
    }
    let mut rejected = None;
    for uri in choices {
        let Some(client) = discovery.register(uri, &mut rejected).await? else {
            continue;
        };
        let grant = json!({"purpose":"mcp","server_url":target.address,"binding":target.binding,
            "resource_url":resource_url,"issuer":meta["issuer"],"token_endpoint":meta["token_endpoint"],
            "client":client,"token":null,"token_expires_at":null});
        let nonce = random::<32>()?;
        let mut pending = json!({"grant":grant,"user_id":actor.user.id,"verifier":"","redirect_uri":"","device":null});
        let (ttl, output) = if let Some(uri) = uri {
            let verifier = random::<64>()?;
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            let mut url = endpoint(
                meta["authorization_endpoint"]
                    .as_str()
                    .ok_or_else(invalid)?,
            )?;
            if url.query_pairs().any(|(k, _)| {
                matches!(
                    k.as_ref(),
                    "code_challenge"
                        | "code_challenge_method"
                        | "redirect_uri"
                        | "state"
                        | "client_id"
                        | "resource"
                        | "response_type"
                )
            }) {
                return Err(invalid());
            }
            url.query_pairs_mut()
                .append_pair("response_type", "code")
                .append_pair(
                    "client_id",
                    client["client_id"].as_str().ok_or_else(invalid)?,
                )
                .append_pair("redirect_uri", uri)
                .append_pair("state", &nonce)
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256")
                .append_pair("resource", &resource_url);
            if let Some(scope) = &discovery.scope {
                url.query_pairs_mut().append_pair("scope", scope);
            }
            pending["verifier"] = json!(verifier);
            pending["redirect_uri"] = json!(uri);
            let script = (uri == RELAY).then(|| {
                format!(
                    "{}\nif __name__ == '__main__':\n    sys.exit(0 if connect({}, {}) else 1)\n",
                    include_str!("loopback.py.in"),
                    json!(url.as_str()),
                    json!(callback)
                )
            });
            (
                600,
                json!({"method":"redirect","authorization_url":url.as_str(),"redirect_uri":uri,"local_script":script,"device":null}),
            )
        } else {
            let mut request = grant;
            let device_endpoint = endpoint(
                meta["device_authorization_endpoint"]
                    .as_str()
                    .ok_or_else(invalid)?,
            )?;
            request["token_endpoint"] = json!(device_endpoint.as_str());
            let fields = discovery
                .scope
                .as_deref()
                .map(|s| ("scope", s))
                .into_iter()
                .collect::<Vec<_>>();
            let reply = mcp_oauth::request_grant(&request, &fields)
                .await
                .ok_or_else(unavailable)?;
            let status = reply.status();
            if matches!(status.as_u16(), 401 | 403 | 404 | 405) {
                continue;
            }
            let values = response_body(reply).await?;
            if status != StatusCode::OK {
                if matches!(
                    values["error"].as_str(),
                    Some("unsupported_grant_type" | "unauthorized_client")
                ) {
                    continue;
                }
                return Err(invalid());
            }
            let verification = endpoint(
                values["verification_uri_complete"]
                    .as_str()
                    .or_else(|| values["verification_uri"].as_str())
                    .ok_or_else(invalid)?,
            )?;
            let expires = values["expires_in"]
                .as_i64()
                .filter(|v| *v > 0)
                .ok_or_else(invalid)?
                .min(600);
            let interval = values["interval"].as_u64().unwrap_or(5);
            if !(1..=600).contains(&interval)
                || !values["device_code"]
                    .as_str()
                    .is_some_and(|s| (1..=8192).contains(&s.len()))
                || !values["user_code"]
                    .as_str()
                    .is_some_and(|s| (1..=128).contains(&s.len()))
            {
                return Err(invalid());
            }
            pending["device"] = json!({"device_code":values["device_code"],"interval":interval,"next_poll_at":now()+interval as f64});
            (
                expires,
                json!({"method":"device","authorization_url":"","redirect_uri":"","local_script":null,
                "device":{"state":nonce,"user_code":values["user_code"],"verification_uri":verification.as_str(),"interval":interval}}),
            )
        };
        let (mut tx, account) = checked_account(state, actor, headers, id).await?;
        if !bound(&pending["grant"], &resource(&mut tx, &account, key).await?) {
            return Err(invalid());
        }
        sqlx::query("INSERT INTO public.connection_oauth(connection_id,pending,state_hash,expires_at)
            VALUES($1,$2,$3,clock_timestamp()+make_interval(secs=>$4))
            ON CONFLICT(connection_id) DO UPDATE SET pending=EXCLUDED.pending,state_hash=EXCLUDED.state_hash,expires_at=EXCLUDED.expires_at")
            .bind(id).bind(write(&pending,key)?).bind(hash(&nonce)).bind(ttl as f64)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(Json(output));
    }
    if let Some(error) = rejected {
        return Err(error);
    }
    Ok(Json(
        json!({"method":"configure","authorization_url":"","redirect_uri":callback,"local_script":null,"device":null}),
    ))
}
