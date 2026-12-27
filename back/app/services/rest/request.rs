use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Method, Url,
    header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use std::time::Duration;

fn destination(base: &str, path: &str) -> Option<Url> {
    if base.contains(['\\', '?', '#'])
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let authority = base.split_once("://")?.1.split('/').next()?;
    let origin = Url::parse(base).ok()?;
    if authority.is_empty()
        || authority.contains('@')
        || origin.port() == Some(0)
        || !matches!(origin.scheme(), "http" | "https")
        || !origin.has_host()
    {
        return None;
    }
    // Check decoded path components without changing the caller's encoding.
    let mut decoded = path.to_owned();
    // Decoding each escape strictly shortens the string. Check every
    // level without assuming a fixed number of encoding passes.
    while decoded.contains('%') {
        let mut bytes = decoded.bytes();
        let mut next = Vec::new();
        while let Some(b) = bytes.next() {
            next.push(if b == b'%' {
                let hi = (bytes.next()? as char).to_digit(16)?;
                let lo = (bytes.next()? as char).to_digit(16)?;
                (hi * 16 + lo) as u8
            } else {
                b
            });
        }
        decoded = String::from_utf8_lossy(&next).into_owned();
    }
    if decoded.trim_start().starts_with("//")
        || decoded.contains(['%', '\\', '?', '#'])
        || decoded.chars().any(char::is_control)
        || Url::parse(&decoded).is_ok()
        || decoded.split('/').any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let url = Url::parse(&format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    ))
    .ok()?;
    let prefix = format!("{}/", origin.path().trim_end_matches('/'));
    (url.origin() == origin.origin() && url.path().starts_with(&prefix)).then_some(url)
}

fn header(headers: &mut HeaderMap, name: &str, value: &str, private: bool) -> Option<()> {
    let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
    if matches!(
        name.as_str(),
        "host" | "content-length" | "transfer-encoding" | "connection"
    ) || !value.is_ascii()
    {
        return None;
    }
    let mut value = HeaderValue::from_str(value).ok()?;
    value.set_sensitive(private);
    headers.try_insert(name, value).ok()?;
    Some(())
}

pub(super) fn build(
    config: &Value,
    params: &BTreeMap<String, String>,
    mut secrets: BTreeSet<String>,
    input: &Value,
) -> Option<Prepared> {
    let obj = input.as_object()?;
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "method" | "path" | "params" | "headers" | "json_body" | "text_body" | "form"
        )
    }) {
        return None;
    }
    let method = obj.get("method").map_or(Some("GET"), Value::as_str)?;
    if !matches!(
        method,
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    ) {
        return None;
    }
    let base = config["base_url"].as_str()?;
    let base = if let Some(reference) = base.strip_prefix("${connection:") {
        params.get(reference.strip_suffix('}')?)?.as_str()
    } else {
        base
    };
    let mut url = destination(base, obj.get("path").map_or(Some(""), Value::as_str)?)?;
    let mut headers = HeaderMap::new();
    if let Some(fields) = obj.get("headers") {
        for (k, v) in fields.as_object()? {
            header(&mut headers, k, v.as_str()?, false)?;
        }
    }
    for (name, key) in config["header_params"].as_object()? {
        header(&mut headers, name, params.get(key.as_str()?)?, true)?;
    }
    let auth = &config["auth"];
    let mode = auth["type"].as_str()?;
    let query = auth["query_name"].as_str()?;
    if let Some(fields) = obj.get("params") {
        for (k, v) in fields.as_object()? {
            let mut add = |value: &str| {
                if mode != "query" || k != query {
                    url.query_pairs_mut().append_pair(k, value);
                }
            };
            match v {
                Value::String(s) => add(s),
                Value::Number(_) | Value::Bool(_) => add(&v.to_string()),
                Value::Array(values) => {
                    for value in values {
                        add(value.as_str()?)
                    }
                }
                _ => return None,
            }
        }
    }
    match mode {
        "none" => (),
        "basic" => {
            let login = params.get(auth["login_param"].as_str()?)?;
            let password = params.get(auth["password_param"].as_str()?)?;
            let token = STANDARD.encode(format!("{login}:{password}"));
            header(
                &mut headers,
                "Authorization",
                &format!("Basic {token}"),
                true,
            )?;
            secrets.insert(password.clone());
            secrets.insert(token);
        }
        "query" | "header" | "bearer" => {
            let token = params.get(auth["param"].as_str()?)?;
            secrets.insert(token.clone());
            match mode {
                "query" => {
                    url.query_pairs_mut().append_pair(query, token);
                }
                "header" => header(&mut headers, auth["header_name"].as_str()?, token, true)?,
                _ => header(
                    &mut headers,
                    "Authorization",
                    &format!("Bearer {token}"),
                    true,
                )?,
            }
        }
        _ => return None,
    }
    let mut request = Request::new(Method::from_bytes(method.as_bytes()).ok()?, url);
    if !input["form"].is_null() {
        if obj.contains_key("json_body") || !input["text_body"].is_null() {
            return None;
        }
        let mut encoded = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in input["form"].as_object()? {
            if let Some(items) = value.as_array() {
                for item in items {
                    encoded.append_pair(name, item.as_str()?);
                }
            } else {
                encoded.append_pair(name, value.as_str()?);
            }
        }
        if !headers.contains_key(CONTENT_TYPE) {
            header(
                &mut headers,
                "Content-Type",
                "application/x-www-form-urlencoded",
                false,
            )?;
        }
        *request.body_mut() = Some(encoded.finish().into());
    } else if let Some(value) = obj.get("json_body") {
        if !input["text_body"].is_null() {
            return None;
        }
        if !headers.contains_key(CONTENT_TYPE) {
            header(&mut headers, "Content-Type", "application/json", false)?;
        }
        *request.body_mut() = Some(serde_json::to_vec(value).ok()?.into());
    } else if !input["text_body"].is_null() {
        *request.body_mut() = Some(input["text_body"].as_str()?.to_owned().into());
    }
    *request.headers_mut() = headers;
    let timeout = config["timeout"].as_u64()?;
    let limit = config["max_response_bytes"].as_u64()? as usize;
    if !(1..=300).contains(&timeout) || !(1..=16_777_216).contains(&limit) {
        return None;
    }
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        crate::core::tls::install_default();
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(timeout))
        .build()
        .ok()?;
    Some(Prepared {
        client,
        request,
        limit,
        secrets: response::redactor(secrets)?,
    })
}
