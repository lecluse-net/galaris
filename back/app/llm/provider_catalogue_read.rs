//! Public metadata for the provider picker. Never establishes a connection.

use std::{collections::{BTreeMap, BTreeSet}, sync::OnceLock};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use serde_json::{Value, json};

pub const READ_PRIVILEGES: &[&str] = &[
    "LLM_PROVIDER_ACCESS", "LLM_PROVIDER_EDIT", "LLM_MODEL_ACCESS", "LLM_MODEL_EDIT",
];

fn builtins() -> &'static [Value] {
    // Exported from the incumbent composition order after importing main:
    // [_fixed_catalog_item(profile, None).model_dump(mode="json")
    //  for profile in provider_profiles()]
    // The assembled HTTP parity test covers the complete list and flags.
    static BUILTINS: OnceLock<Vec<Value>> = OnceLock::new();
    BUILTINS.get_or_init(|| serde_json::from_str(include_str!("provider_catalogue_builtins.json"))
        .expect("compiled public provider catalogue"))
}

fn catalogue_code(item: &Value) -> Result<&str, Error> {
    let invalid = || Error::Protocol("invalid verified provider catalogue item".into());
    let code = item["code"].as_str().filter(|code| !code.is_empty()).ok_or_else(invalid)?;
    if item["key"] != format!("catalog:{code}")
        || item["is_custom"] != false
        || !item.get("connection").is_some_and(Value::is_null)
    {
        return Err(invalid());
    }
    Ok(code)
}

fn combine(signed: Vec<Value>) -> Result<Vec<Value>, Error> {
    let mut items = builtins().to_vec();
    items.extend(signed);
    let mut seen = BTreeSet::new();
    for item in &items {
        // The incumbent refuses to promote a set with duplicate stable codes.
        // Never attach a connection to an ambiguous upstream declaration.
        if !seen.insert(catalogue_code(item)?) {
            return Err(Error::Protocol("duplicate verified provider catalogue code".into()));
        }
    }
    Ok(items)
}

/// Compose the browser catalogue from public built-ins, already verified
/// plugin cards in activation order, and local connection/user metadata.
pub async fn read(db: &mut PgConnection, signed: Vec<Value>) -> Result<Value, Error> {
    let mut items = combine(signed)?;
    let rows = query(
        r#"SELECT id, name, catalog_code, provider_type, base_url, transcription_base_url,
            coalesce(api_key <> '',false) AS api_key_configured,
            coalesce(management_api_key <> '',false) AS management_api_key_configured,
            coalesce(oauth_credentials <> '',false) AS oauth_connected,
            user_id, subscription_acknowledged, configuration, is_active,
            coalesce(max_concurrent_calls, CASE WHEN provider_type='ollama' OR catalog_code IS NULL
                THEN 1 ELSE 10 END) AS max_concurrent_calls,
            replace(to_char(created_at AT TIME ZONE 'UTC',
                'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS created_at,
            replace(to_char(updated_at AT TIME ZONE 'UTC',
                'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z') AS updated_at
         FROM public.llm_providers WHERE deleted_at IS NULL ORDER BY name"#,
    ).fetch_all(&mut *db).await?;

    let mut fixed = BTreeMap::new();
    let mut custom = Vec::new();
    for row in &rows {
        let code: Option<&str> = row.try_get("catalog_code")?;
        if let Some(code) = code {
            fixed.insert(code, row);
        } else {
            custom.push(custom_item(row)?);
        }
    }
    for item in &mut items {
        if let Some(row) = fixed.get(catalogue_code(item)?) {
            item["connection"] = public_connection(row)?;
        }
    }
    items.extend(custom);

    let users: Vec<Value> = query_scalar(
        "SELECT jsonb_build_object('id',id,'label',coalesce(nullif(display_name,''),email))
         FROM public.users WHERE is_active ORDER BY display_name,email",
    ).fetch_all(db).await?;
    Ok(json!({"items":items, "active_user_count":users.len(), "users":users}))
}

fn public_connection(row: &PgRow) -> Result<Value, Error> {
    let code: Option<&str> = row.try_get("catalog_code")?;
    let configuration: Value = row.try_get("configuration")?;
    if !configuration.is_object() {
        return Err(Error::Protocol("invalid persisted provider configuration".into()));
    }
    Ok(json!({
        "id":row.try_get::<i32,_>("id")?, "name":row.try_get::<&str,_>("name")?,
        "catalog_code":code, "provider_type":row.try_get::<&str,_>("provider_type")?,
        "base_url":public_url(row.try_get("base_url")?),
        "transcription_base_url":row.try_get::<Option<&str>,_>("transcription_base_url")?.map(public_url),
        "api_key_configured":row.try_get::<bool,_>("api_key_configured")?,
        "management_api_key_configured":row.try_get::<bool,_>("management_api_key_configured")?,
        "oauth_connected":row.try_get::<bool,_>("oauth_connected")?,
        "user_id":row.try_get::<Option<i32>,_>("user_id")?,
        "subscription_acknowledged":row.try_get::<bool,_>("subscription_acknowledged")?,
        "configuration":public_configuration(configuration), "is_custom":code.is_none(),
        "is_active":row.try_get::<bool,_>("is_active")?,
        "created_at":row.try_get::<&str,_>("created_at")?,
        "updated_at":row.try_get::<Option<&str>,_>("updated_at")?,
        "max_concurrent_calls":row.try_get::<i32,_>("max_concurrent_calls")?,
    }))
}

fn custom_item(row: &PgRow) -> Result<Value, Error> {
    let id: i32 = row.try_get("id")?;
    let provider_type: &str = row.try_get("provider_type")?;
    // The legacy bridge registry only registers model management for custom
    // Ollama connections. Quota reader registration is keyed by provider type
    // for custom rows and by stable catalogue code for fixed entries.
    let manages_models = provider_type == "ollama";
    let supports_quota = builtins().iter().any(|item| item["code"] == provider_type && item["supports_quota"] == true);
    let capabilities: &[&str] = if manages_models {
        &["chat", "vision", "embedding"]
    } else {
        &["chat", "vision", "image_generation", "embedding", "transcription", "speech"]
    };
    let connection = public_connection(row)?;
    Ok(json!({
        "key":format!("custom:{id}"), "code":null,
        "display_name":row.try_get::<&str,_>("name")?, "provider_type":provider_type,
        "auth_type":if manages_models { "optional_api_key" } else { "api_key" },
        "default_base_url":connection["base_url"], "default_max_concurrent_calls":connection["max_concurrent_calls"],
        "token_url":null, "documentation_url":null,
        "icon":if manages_models { "dns" } else { "lan" },
        "color":if manages_models { "blue-grey" } else { "grey-8" },
        "api_key_required":!manages_models, "supports_transcription":!manages_models,
        "capabilities":capabilities, "configuration_fields":[],
        "supports_model_management":manages_models, "supports_quota":supports_quota,
        "supports_management_key":false, "management_key_url":null,
        "is_custom":true, "connection":connection,
    }))
}

fn credential_key(name: &str) -> bool {
    let name: String = name.bytes().filter(u8::is_ascii_alphanumeric)
        .map(|code| char::from(code.to_ascii_lowercase())).collect();
    matches!(name.as_str(),
        "secret" | "credential" | "credentials"
        | "apikey" | "xapikey" | "managementapikey" | "xgoogapikey"
        | "token" | "tokenstatic" | "bearertoken" | "accesstoken" | "refreshtoken" | "idtoken"
        | "oauthcredentials" | "oauthaccesstoken" | "oauthrefreshtoken"
        | "password" | "passwd" | "clientsecret" | "privatekey" | "sessiontoken"
        | "authorization" | "proxyauthorization" | "subscriptionkey" | "ocpapimsubscriptionkey")
}

fn credential_argument(name: &str) -> bool {
    credential_key(name) || matches!(name.to_ascii_lowercase().as_str(), "key" | "sig" | "signature")
}

fn credential_value(value: &str) -> bool {
    let value = value.trim();
    if value.get(..7).is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
        || value.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("basic "))
    {
        return true;
    }
    if let Some((header, payload)) = value.split_once('.')
        && let Some((payload, signature)) = payload.split_once('.')
        && !payload.is_empty() && !signature.is_empty() && !signature.contains('.')
        && header.starts_with("eyJ")
        && URL_SAFE_NO_PAD.decode(header).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|header| header["alg"].is_string())
    {
        return true;
    }
    if value.starts_with('g') && value.len() >= 98 {
        let token = value.trim_end_matches('=');
        if URL_SAFE_NO_PAD.decode(token)
            .is_ok_and(|bytes| bytes.len() >= 73 && (bytes.len() - 57) % 16 == 0 && bytes[0] == 0x80)
        {
            return true;
        }
    }
    ["sk-", "xai-", "hf_", "gsk_", "sk_"].iter()
        .any(|prefix| value.starts_with(prefix) && value.len() >= 24
            && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
}

pub(super) fn public_configuration(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(object.into_iter()
            .filter(|(key, _)| !credential_key(key))
            .map(|(key, value)| (key, public_configuration(value))).collect()),
        Value::Array(values) => Value::Array(values.into_iter().map(public_configuration).collect()),
        Value::String(value) if credential_value(&value) => Value::Null,
        Value::String(value) => Value::String(public_url(&value)),
        value => value,
    }
}

fn public_url(raw: &str) -> String {
    if credential_value(raw) { return String::new(); }
    let Ok(mut url) = reqwest::Url::parse(raw) else {
        if raw.split_once("://").is_some_and(|(_, location)|
            location.split(['/', '?', '#']).next().is_some_and(|authority| authority.contains('@')))
        {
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
        && (credential_value(fragment) || fragment.split('&').any(|pair|
            pair.split_once('=').is_some_and(|(key, value)| credential_argument(key) || credential_value(value))))
    {
        url.set_fragment(None);
        changed = true;
    }
    if changed { url.to_string() } else { raw.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_cards_preserve_order_and_reject_duplicate_codes() {
        let card = |code: &str| json!({"code":code,"key":format!("catalog:{code}"),"is_custom":false,"connection":null});
        let cards = combine(vec![card("synthetic-second"), card("synthetic-first")]).unwrap();
        assert_eq!(cards[builtins().len()..], [card("synthetic-second"), card("synthetic-first")]);
        assert!(combine(vec![card("openrouter")]).is_err());
        assert!(combine(vec![card("synthetic"), card("synthetic")]).is_err());
    }
}
