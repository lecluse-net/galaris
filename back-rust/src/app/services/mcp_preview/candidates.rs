//! Human-prepared definitions live in the Rust process only. Neither the
//! reference nor a successful lookup authorizes execution or persistence.
use super::super::{catalog_validation, configuration_fields};
use super::*;
use crate::app::connection::parameters::{self, GlobalUpdate};
use crate::core::params::crypto::Encryption;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::sync::{LazyLock, Mutex};

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::services) struct Candidate {
    pub agent_id: i32,
    pub definition: Value,
    #[serde(default)]
    pub params: Params,
}

struct Entry {
    agent: i32,
    code: String,
    expires: Instant,
    encrypted: String,
}
static CACHE: LazyLock<Mutex<BTreeMap<String, Entry>>> = LazyLock::new(Default::default);
const TTL: u64 = 900;

pub(super) fn validate(data: &Candidate, key: &Encryption) -> Option<String> {
    let definition = &data.definition;
    let code = definition["code"].as_str()?;
    let fields = definition.as_object()?;
    if data.agent_id <= 0
        || code.len() > 100
        || !code.starts_with(|c: char| c.is_ascii_lowercase())
        || !code
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        || !(1..=255).contains(&definition["label"].as_str()?.chars().count())
        || fields.keys().any(|k| {
            !matches!(
                k.as_str(),
                "code"
                    | "label"
                    | "description"
                    | "icon"
                    | "catalog"
                    | "capabilities"
                    | "mcp_config"
                    | "rest_config"
                    | "file_share_config"
                    | "messenger_config"
                    | "listener_config"
                    | "mail_config"
                    | "calendar_config"
                    | "connection_schema"
                    | "work_config"
            )
        })
        || fields.get("description").is_some_and(|d| !d.is_string())
        || fields
            .get("connection_schema")
            .is_some_and(|s| !s.is_object())
        || data.params.len() > 100
    {
        return None;
    }
    catalog_validation::validate(definition).ok()?;
    let config = configuration_fields::mcp(&definition["mcp_config"]).ok()?;
    let raw = config["url"].as_str()?;
    let url = reqwest::Url::parse(raw).ok()?;
    if !matches!(config["type"].as_str()?, "http" | "sse")
        || config["command"].as_str().is_some_and(|s| !s.is_empty())
        || !config["args"].as_array()?.is_empty()
        || !config["env"].as_object()?.is_empty()
        || !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || config["auth"]["url_param"]
            .as_str()
            .is_some_and(|p| !p.is_empty())
    {
        return None;
    }
    let schema = &definition["connection_schema"];
    let auth = &config["auth"];
    let secret = if auth["type"] == "basic" {
        Some(auth["password_param"].as_str()?)
    } else {
        auth["param"].as_str().filter(|v| !v.is_empty())
    };
    if secret.is_some_and(|name| schema["params"][name]["type"] != "password") {
        return None;
    }
    for (name, field) in schema["params"].as_object().into_iter().flatten() {
        if field["type"] == "password" && raw.contains(&format!("${{connection:{name}}}")) {
            return None;
        }
    }
    let updates = updates(data);
    parameters::update_globals(schema, &Default::default(), updates, Some(key)).ok()?;
    let mut normalized = serde_json::to_value(data).ok()?;
    normalized["definition"]["mcp_config"] = config;
    normalized["definition"]["connection_schema"] =
        configuration_fields::connection_schema(schema).ok()?;
    let fields = normalized["definition"].as_object_mut()?;
    fields.entry("description").or_insert(json!(""));
    for name in [
        "icon",
        "catalog",
        "capabilities",
        "rest_config",
        "file_share_config",
        "messenger_config",
        "listener_config",
        "mail_config",
        "calendar_config",
        "work_config",
    ] {
        fields.entry(name).or_insert(Value::Null);
    }
    let payload = normalized.to_string();
    (payload.len() <= 131072).then_some(payload)
}

pub(in crate::app::services) fn updates(data: &Candidate) -> BTreeMap<String, GlobalUpdate> {
    data.params
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                GlobalUpdate {
                    value: value.clone(),
                    forced: false,
                    clear: false,
                },
            )
        })
        .collect()
}

fn store(data: &Candidate, key: &Encryption) -> Option<String> {
    let payload = validate(data, key)?;
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).ok()?;
    let reference = URL_SAFE_NO_PAD.encode(bytes);
    let encrypted = key.encrypt(&payload);
    let mut cache = CACHE.lock().ok()?;
    let now = Instant::now();
    cache.retain(|_, entry| entry.expires > now);
    if cache.len() >= 32 || cache.contains_key(&reference) {
        return None;
    }
    cache.insert(
        reference.clone(),
        Entry {
            agent: data.agent_id,
            code: data.definition["code"].as_str()?.to_owned(),
            expires: now + Duration::from_secs(TTL),
            encrypted,
        },
    );
    Some(reference)
}

// Approval text contains only the public code, never the bearer reference.
pub(in crate::app::services) fn public_code(reference: &str) -> Option<String> {
    let cache = CACHE.lock().ok()?;
    let entry = cache.get(reference)?;
    (entry.expires > Instant::now()).then(|| entry.code.clone())
}

pub(in crate::app::services) fn lookup(
    reference: &str,
    agent: i32,
    key: &Encryption,
) -> Option<Candidate> {
    let encrypted = {
        let cache = CACHE.lock().ok()?;
        let entry = cache.get(reference)?;
        if entry.agent != agent || entry.expires <= Instant::now() {
            return None;
        }
        entry.encrypted.clone()
    };
    let candidate: Candidate = serde_json::from_str(&key.decrypt(&encrypted).ok()?).ok()?;
    (candidate.agent_id == agent).then_some(candidate)
}

pub(super) async fn prepare(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<Candidate>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["SERVICE_EDIT"]).await?;
    if data.agent_id <= 0 {
        return Err(invalid(&headers));
    }
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await? {
        return Err(denied());
    }
    let all =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT id FROM agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(data.agent_id)
    .bind(actor.user.id)
    .bind(all)
    .fetch_optional(&mut *tx)
    .await?;
    if found.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            not_found(&headers, data.agent_id),
        ));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let reference = store(&data, key).ok_or_else(|| invalid(&headers))?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({"agent_id":data.agent_id,"code":data.definition["code"],"reference":reference,"expires_in_seconds":TTL}),
        ),
    ))
}

#[derive(Deserialize)]
struct Proof {
    purpose: String,
    agent: i32,
    reference: String,
    nonce: String,
    issued: i64,
}

// Only installed on the internal coexistence listener. Both directions use
// authenticated encryption, and Python binds the reply to its fresh nonce.
pub(super) async fn resolve(
    State(state): State<AppState>,
    Json(token): Json<String>,
) -> Result<Json<String>, ApiError> {
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    if token.len() > 2048 {
        return Err(denied());
    }
    let proof: Proof =
        serde_json::from_str(&key.decrypt(&token).map_err(|_| denied())?).map_err(|_| denied())?;
    if proof.purpose != "resolve-mcp-candidate-v1"
        || proof.nonce.len() != 43
        || proof.issued.abs_diff(chrono::Utc::now().timestamp()) > 30
    {
        return Err(denied());
    }
    let data = lookup(&proof.reference, proof.agent, key).ok_or_else(denied)?;
    let response =
        json!({"purpose":"resolved-mcp-candidate-v1","nonce":proof.nonce,"candidate":data});
    Ok(Json(key.encrypt(&response.to_string())))
}
