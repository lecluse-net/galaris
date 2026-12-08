//! Public projection of historical signed-provider configuration.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
fn credential_key(name: &str) -> bool {
    let name: String = name
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|code| char::from(code.to_ascii_lowercase()))
        .collect();
    matches!(
        name.as_str(),
        "secret"
            | "credential"
            | "credentials"
            | "apikey"
            | "xapikey"
            | "managementapikey"
            | "xgoogapikey"
            | "token"
            | "tokenstatic"
            | "bearertoken"
            | "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "oauthcredentials"
            | "oauthaccesstoken"
            | "oauthrefreshtoken"
            | "password"
            | "passwd"
            | "clientsecret"
            | "privatekey"
            | "sessiontoken"
            | "authorization"
            | "proxyauthorization"
            | "subscriptionkey"
            | "ocpapimsubscriptionkey"
    )
}

fn credential_argument(name: &str) -> bool {
    credential_key(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "key" | "sig" | "signature"
        )
}

fn credential_value(value: &str) -> bool {
    let value = value.trim();
    if value
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
        || value
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("basic "))
    {
        return true;
    }
    if let Some((header, payload)) = value.split_once('.')
        && let Some((payload, signature)) = payload.split_once('.')
        && !payload.is_empty()
        && !signature.is_empty()
        && !signature.contains('.')
        && header.starts_with("eyJ")
        && URL_SAFE_NO_PAD
            .decode(header)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|header| header["alg"].is_string())
    {
        return true;
    }
    if value.starts_with('g') && value.len() >= 98 {
        let token = value.trim_end_matches('=');
        if URL_SAFE_NO_PAD.decode(token).is_ok_and(|bytes| {
            bytes.len() >= 73 && (bytes.len() - 57) % 16 == 0 && bytes[0] == 0x80
        }) {
            return true;
        }
    }
    ["sk-", "xai-", "hf_", "gsk_", "sk_"].iter().any(|prefix| {
        value.starts_with(prefix)
            && value.len() >= 24
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

pub(in crate::app::llm) fn public_configuration(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .filter(|(key, _)| !credential_key(key))
                .map(|(key, value)| (key, public_configuration(value)))
                .collect(),
        ),
        Value::Array(values) => {
            Value::Array(values.into_iter().map(public_configuration).collect())
        }
        Value::String(value) if credential_value(&value) => Value::Null,
        Value::String(value) => Value::String(public_url(&value)),
        value => value,
    }
}

pub(in crate::app::llm) fn public_url(raw: &str) -> String {
    if credential_value(raw) {
        return String::new();
    }
    let Ok(mut url) = reqwest::Url::parse(raw) else {
        if raw.split_once("://").is_some_and(|(_, location)| {
            location
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|authority| authority.contains('@'))
        }) {
            return String::new();
        }
        return raw.to_owned();
    };
    if !matches!(url.scheme(), "http" | "https") {
        return raw.to_owned();
    }
    let mut changed = false;
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_password(None);
        let _ = url.set_username("");
        changed = true;
    }
    let mut query = url.query_pairs().into_owned().collect::<Vec<_>>();
    let count = query.len();
    query.retain(|(name, value)| !credential_argument(name) && !credential_value(value));
    if query.len() != count {
        url.set_query(None);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        changed = true;
    }
    if let Some(fragment) = url.fragment()
        && (credential_value(fragment)
            || fragment.split('&').any(|pair| {
                pair.split_once('=')
                    .is_some_and(|(key, value)| credential_argument(key) || credential_value(value))
            }))
    {
        url.set_fragment(None);
        changed = true;
    }
    if changed {
        url.to_string()
    } else {
        raw.to_owned()
    }
}
