use crate::core::authorize::ActorGrants as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};

use super::{
    provider_catalog::{self, ProviderProfile},
    provider_signed,
};
use crate::core::{
    http::{ApiError, AppState},
    crypto::Encryption,
    user::Actor,
};
use axum::http::{HeaderMap, StatusCode};

mod personal;

pub(super) const EDIT: &[&str] = &["LLM_PROVIDER_EDIT"];

pub(super) const CHATGPT: &str = crate::modules::SUBSCRIPTION.code;
pub(super) const CHAT_CAPABILITIES: &[&str] = &[
    "chat",
    "vision",
    "image_generation",
    "embedding",
    "transcription",
    "speech",
];

// The stored credentials are deliberately not serializable. Catalogue reads
// project only presence flags and cannot be passed to provider transports.
#[derive(FromRow, PartialEq)]
pub(super) struct Provider<T = Option<String>> {
    pub id: i32,
    pub name: String,
    pub catalog_code: Option<String>,
    pub provider_type: String,
    pub base_url: String,
    pub transcription_base_url: Option<String>,
    pub api_key: T,
    pub management_api_key: T,
    pub oauth_credentials: T,
    pub user_id: Option<i32>,
    pub chatgpt_configured: bool,
    pub subscription_acknowledged: bool,
    pub configuration: Value,
    pub is_active: bool,
    pub max_concurrent_calls: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}

const SELECT: &str = "SELECT id, name, catalog_code, provider_type, base_url,
    transcription_base_url, api_key, management_api_key, oauth_credentials, user_id,
    subscription_acknowledged, chatgpt_configured, configuration, is_active, max_concurrent_calls,
    created_at, updated_at FROM public.llm_providers WHERE deleted_at IS NULL";

const DIRECTORY: &str = "SELECT id, name, catalog_code, provider_type, base_url,
    transcription_base_url, NULLIF(api_key,'') IS NOT NULL AS api_key,
    NULLIF(management_api_key,'') IS NOT NULL AS management_api_key,
    NULLIF(oauth_credentials,'') IS NOT NULL AS oauth_credentials, user_id,
    subscription_acknowledged, chatgpt_configured, configuration, is_active, max_concurrent_calls,
    created_at, updated_at FROM public.llm_providers WHERE deleted_at IS NULL";

pub(super) trait Credential {
    fn configured(&self) -> bool;
}

impl Credential for bool {
    fn configured(&self) -> bool {
        *self
    }
}

impl Credential for Option<String> {
    fn configured(&self) -> bool {
        present(self.as_deref())
    }
}

impl<T: Credential> Provider<T> {
    pub fn personal_present(&self) -> bool {
        self.catalog_code.as_deref() == Some(CHATGPT)
            && (self.chatgpt_configured
                || self.is_active
                || self.subscription_acknowledged
                || self.oauth_credentials.configured())
    }
    pub fn signed_code(&self) -> Option<&str> {
        self.catalog_code
            .as_deref()
            .filter(|code| provider_signed::is_signed_code(code))
    }

    pub fn profile(&self) -> Option<&'static ProviderProfile> {
        self.catalog_code
            .as_deref()
            .and_then(provider_catalog::by_code)
    }

    pub fn legacy_profile(&self) -> Option<&'static ProviderProfile> {
        if self.signed_code().is_some() || self.provider_type == "decision" {
            None
        } else {
            self.profile()
                .or_else(|| provider_catalog::by_endpoint(&self.base_url))
        }
    }

    pub fn managed_provider(&self) -> Option<&'static provider_catalog::ManagedProvider> {
        provider_catalog::managed(&self.provider_type).filter(|_| self.signed_code().is_none())
    }

    pub fn manages_models(&self) -> bool {
        self.managed_provider().is_some()
    }

    pub fn capabilities(&self) -> &'static [&'static str] {
        if self.signed_code().is_some() {
            return provider_signed::CAPABILITIES;
        }
        if self.catalog_code.is_none() && self.provider_type == "decision" {
            return &["decision"];
        }
        self.profile().map_or_else(
            || {
                self.managed_provider()
                    .map_or(CHAT_CAPABILITIES, |provider| provider.capabilities)
            },
            |profile| profile.capabilities,
        )
    }

    pub fn concurrent_calls(&self) -> i32 {
        self.max_concurrent_calls.unwrap_or_else(|| {
            if self.manages_models() || self.catalog_code.is_none() {
                1
            } else {
                10
            }
        })
    }

    pub fn public(&self) -> Value {
        let mut data = json!({
            "id": self.id, "name": self.name, "catalog_code": self.catalog_code,
            "provider_type": self.provider_type, "base_url": self.base_url,
            "transcription_base_url": self.transcription_base_url,
            "api_key_configured": self.api_key.configured(),
            "management_api_key_configured": self.management_api_key.configured(),
            "oauth_connected": self.oauth_credentials.configured(),
            "user_id": self.user_id, "subscription_acknowledged": self.subscription_acknowledged,
            "configuration": self.configuration, "is_custom": self.catalog_code.is_none(),
            "is_active": self.is_active, "created_at": self.created_at, "updated_at": self.updated_at,
            "max_concurrent_calls": self.concurrent_calls(),
        });
        if self.signed_code().is_some() {
            use provider_signed::public::{public_configuration, public_url};
            data["configuration"] = public_configuration(data["configuration"].take());
            data["base_url"] = json!(public_url(&self.base_url));
            data["transcription_base_url"] =
                json!(self.transcription_base_url.as_deref().map(public_url));
        }
        data
    }
}

fn present(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

pub(super) fn not_found(id: i32) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, format!("Provider {id} not found"))
}

pub(super) fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

pub(super) async fn list(pool: &PgPool, active_only: bool) -> Result<Vec<Provider<bool>>, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{DIRECTORY} AND (NOT $1 OR is_active) ORDER BY name, id"
    )))
    .bind(active_only)
    .fetch_all(pool)
    .await?)
}

pub(super) async fn detail(pool: &PgPool, id: i32) -> Result<Option<Provider<bool>>, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{DIRECTORY} AND id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub(super) async fn active_for_discovery(
    pool: &PgPool,
    ids: &[i32],
) -> Result<std::collections::BTreeMap<i32, Provider>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Provider>(sqlx::AssertSqlSafe(format!("{SELECT} AND is_active AND id=ANY($1)")))
        .bind(ids)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(|provider| (provider.id, provider)).collect())
}

pub(super) async fn read(pool: &PgPool, id: i32) -> Result<Provider, ApiError> {
    find(pool, id).await?.ok_or_else(|| not_found(id))
}

pub(super) async fn find(pool: &PgPool, id: i32) -> Result<Option<Provider>, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} AND id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub(super) fn missing(headers: &HeaderMap, id: i32) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, missing_message(headers, id))
}

pub(super) fn missing_message(headers: &HeaderMap, id: i32) -> String {
    crate::core::http::localized(
        headers,
        [
            &format!("Provider {id} not found"),
            &format!("Fournisseur {id} introuvable"),
            &format!("Provider {id} not found"),
        ],
    )
    .to_owned()
}

pub(super) async fn lock(
    connection: &mut PgConnection,
    headers: &HeaderMap,
    id: i32,
) -> Result<Provider, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} AND id = $1 FOR UPDATE")))
        .bind(id)
        .fetch_optional(connection)
        .await?
        .ok_or_else(|| missing(headers, id))
}

pub(super) async fn read_catalog(
    pool: &PgPool,
    code: &str,
    owner: i32,
) -> Result<Option<Provider>, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SELECT} AND catalog_code = $1 AND ($1 <> $3 OR user_id = $2)"
    )))
    .bind(code)
    .bind(owner)
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_optional(pool)
    .await?)
}

pub(super) async fn personal_chatgpt(
    pool: &PgPool,
    owner: i32,
) -> Result<Option<Provider>, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SELECT} AND catalog_code=$2 AND user_id=$1
           AND (chatgpt_configured OR is_active OR subscription_acknowledged
                OR NULLIF(oauth_credentials, '') IS NOT NULL)"
    )))
    .bind(owner)
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_optional(pool)
    .await?)
}

pub(super) async fn set_consent(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    acknowledged: bool,
) -> Result<Provider, ApiError> {
    configure_in_scope(
        state,
        actor,
        headers,
        CHATGPT,
        true,
        Configuration {
            user_id: Some(Some(actor.user.id)),
            subscription_acknowledged: Some(acknowledged),
            is_active: Some(acknowledged),
            ..Default::default()
        },
    )
    .await
}

pub(super) fn provided<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn nonnegative<'de, D>(deserializer: D) -> Result<Option<i32>, D::Error>
where
    D: Deserializer<'de>,
{
    let n = i32::deserialize(deserializer)?;
    if n < 0 {
        return Err(serde::de::Error::custom("Concurrency cannot be negative"));
    }
    Ok(Some(n))
}

#[derive(Default, Deserialize)]
pub(super) struct Configuration {
    #[serde(default, deserialize_with = "provided")]
    api_key: Option<Option<String>>,
    #[serde(default, deserialize_with = "provided")]
    management_api_key: Option<Option<String>>,
    is_active: Option<bool>,
    connection_label: Option<String>,
    configuration: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "provided")]
    user_id: Option<Option<i32>>,
    subscription_acknowledged: Option<bool>,
    #[serde(default, deserialize_with = "nonnegative")]
    max_concurrent_calls: Option<i32>,
}

#[derive(Deserialize)]
pub(super) struct Create {
    name: String,
    catalog_code: Option<String>,
    provider_type: Option<String>,
    base_url: String,
    #[serde(flatten)]
    configuration: Configuration,
}

#[derive(Deserialize)]
pub(super) struct Update {
    name: Option<String>,
    provider_type: Option<String>,
    base_url: Option<String>,
    #[serde(default, deserialize_with = "provided")]
    transcription_base_url: Option<Option<String>>,
    #[serde(flatten)]
    configuration: Configuration,
}

pub(super) async fn create(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    data: Create,
) -> Result<Provider, ApiError> {
    let provider_type = data.provider_type.as_deref().unwrap_or("openai_compatible");
    if let Some(code) = data.catalog_code.as_deref().filter(|code| !code.is_empty()) {
        if code == CHATGPT {
            return personal::create(state, actor, headers, data.configuration).await;
        }
        return configure(state, actor, headers, code, data.configuration).await;
    }
    if provider_type != "openai_compatible"
        && let Some(profile) = provider_catalog::PROFILES
            .iter()
            .find(|p| p.provider_type == provider_type)
    {
        return configure(state, actor, headers, profile.code, data.configuration).await;
    }
    let mut provider = new_provider(data.name.trim(), provider_type, &data.base_url, None)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, headers, EDIT).await?;
    apply_configuration(&mut tx, state, &mut provider, data.configuration).await?;
    let result = insert(&mut tx, &provider, actor.user.id).await?;
    crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers"]).commit(tx).await?;
    Ok(result)
}

pub(super) async fn configure(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    code: &str,
    data: Configuration,
) -> Result<Provider, ApiError> {
    configure_in_scope(state, actor, headers, code, false, data).await
}

async fn configure_in_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    code: &str,
    personal_consent: bool,
    mut data: Configuration,
) -> Result<Provider, ApiError> {
    let mut tx = state.pool.begin().await?;
    if provider_signed::is_signed_code(code) {
        provider_signed::lock_writer(&mut tx, actor, headers, EDIT).await?;
    }
    // Personal connections have an owner in addition to the catalogue key.
    let owner = actor.user.id;
    let shared_limit = if code == CHATGPT {
        if data.user_id.is_some_and(|id| id != Some(owner)) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Only the owner can configure this subscription",
            ));
        }
        data.user_id = Some(Some(owner));
        sqlx::query("SELECT pg_advisory_xact_lock(5497933, 2)")
            .execute(&mut *tx)
            .await?;
        if personal_consent {
            actor.require_web_session(headers)?;
            actor.lock_web_session(&mut tx, headers).await?;
        } else {
            actor.lock_grant(&mut tx, headers, EDIT).await?;
        }
        data.max_concurrent_calls.take()
    } else {
        None
    };
    // Serialize first insert and edits so omitted secrets retain the latest value.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('galaris.llm.provider.catalog.' || $1, 0))",
    )
    .bind(code)
    .execute(&mut *tx)
    .await?;
    if code != CHATGPT && !provider_signed::is_signed_code(code) {
        actor.lock_grant(&mut tx, headers, EDIT).await?;
    }
    let signed = provider_signed::resolve(&mut tx, code).await?;
    let (label, provider_type, endpoint) = match (provider_catalog::by_code(code), &signed) {
        (Some(profile), _) => (
            profile.display_name,
            profile.provider_type,
            profile.base_url,
        ),
        (None, Some(profile)) => (
            profile.display_name.as_str(),
            provider_signed::PROVIDER_TYPE,
            profile.base_url.as_str(),
        ),
        (None, None) => return Err(invalid(format!("Unknown provider catalog code: {code}"))),
    };
    let existing: Option<Provider> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SELECT} AND catalog_code = $1 AND ($1 <> $3 OR user_id = $2) FOR UPDATE"
    )))
    .bind(code)
    .bind(owner)
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_optional(&mut *tx)
    .await?;
    let mut provider = if let Some(existing) = existing {
        existing
    } else {
        let used: Vec<String> =
            sqlx::query_scalar("SELECT name FROM public.llm_providers WHERE deleted_at IS NULL")
                .fetch_all(&mut *tx)
                .await?;
        let preferred = if code == CHATGPT {
            format!("{label} ({owner})")
        } else {
            label.to_owned()
        };
        let name = available_name(&used, &preferred);
        new_provider(&name, provider_type, endpoint, Some(code))?
    };
    if let Some(profile) = &signed {
        pin_signed(&mut provider, profile, &mut data)?;
    }
    data.is_active.get_or_insert(true);
    apply_configuration(&mut tx, state, &mut provider, data).await?;
    let result = if provider.id == 0 {
        insert(&mut tx, &provider, actor.user.id).await?
    } else {
        persist(&mut tx, &provider, actor.user.id).await?
    };
    if let Some(limit) = shared_limit {
        super::provider_capacity::configure(&mut tx, limit).await?;
    }
    crate::core::store::commit(tx, &state.pool, &["llm_providers"]).await?;
    Ok(result)
}

fn available_name(used: &[String], preferred: &str) -> String {
    let mut name = preferred.to_owned();
    let mut suffix = 2;
    while used.contains(&name) {
        name = format!("{preferred} ({suffix})");
        suffix += 1;
    }
    name
}

pub(super) async fn update(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    mut data: Update,
) -> Result<Provider, ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_writer_for_provider(&mut tx, actor, headers, id).await?;
    let mut provider = lock(&mut tx, headers, id).await?;
    if provider.catalog_code.as_deref() == Some(CHATGPT) {
        let updated = personal::update(&mut tx, state, actor.user.id, provider, data).await?;
        crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers"]).commit(tx).await?;
        return Ok(updated);
    }
    if let Some(code) = provider.signed_code() {
        let profile = provider_signed::resolve(&mut tx, code)
            .await?
            .ok_or_else(provider_signed::unavailable)?;
        pin_signed(&mut provider, &profile, &mut data.configuration)?;
    } else if provider.profile().is_none() {
        if let Some(name) = data.name {
            provider.name = name;
        }
        if let Some(provider_type) = data.provider_type {
            // Fixed personal OAuth identities can only be created via the catalog.
            if provider_type == crate::modules::SUBSCRIPTION.provider_type {
                return Err(invalid(
                    "Configure the ChatGPT subscription through its catalog entry",
                ));
            }
            provider.provider_type = provider_type;
        }
        let destination = data.base_url.as_deref().map(clean_url).transpose()?;
        let transcription = match data.transcription_base_url {
            Some(url) => Some(
                url.as_deref()
                    .filter(|url| !url.trim().is_empty())
                    .map(clean_url)
                    .transpose()?,
            ),
            None => None,
        };
        // Both discovery and inference can send the saved key. A change to
        // either destination must not silently forward it to a new endpoint.
        let new_destination = destination
            .iter()
            .chain(transcription.iter().flatten())
            .any(|url| {
                url != provider.base_url.trim_end_matches('/')
                    && !provider
                        .transcription_base_url
                        .as_deref()
                        .is_some_and(|prior| url == prior.trim_end_matches('/'))
            });
        if new_destination && present(provider.api_key.as_deref()) {
            let reuses_key = match &data.configuration.api_key {
                None => true,
                Some(None) => false,
                Some(Some(key)) => key == "**********" || Some(key) == provider.api_key.as_ref(),
            };
            if reuses_key {
                return Err(invalid(
                    "Replace or remove the saved API key before changing the endpoint",
                ));
            }
        }
        if let Some(url) = destination {
            provider.base_url = url;
        }
        if let Some(url) = transcription {
            provider.transcription_base_url = url;
        }
    }
    let previous_capacity = provider.concurrent_calls();
    apply_configuration(&mut tx, state, &mut provider, data.configuration).await?;
    let result = persist(&mut tx, &provider, actor.user.id).await?;
    if result.concurrent_calls() != previous_capacity {
        sqlx::query("SELECT pg_catalog.pg_notify('llm_provider_capacity', $1::integer::text)")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers"]).commit(tx).await?;
    Ok(result)
}

fn pin_signed(
    provider: &mut Provider,
    profile: &provider_signed::ProviderDeclaration,
    configuration: &mut Configuration,
) -> Result<(), ApiError> {
    // Both an omitted key and the historical picker placeholder leave the
    // encrypted credential untouched on the same connection.
    if configuration.api_key.as_ref().and_then(Option::as_deref) == Some("**********") {
        configuration.api_key = None;
    }
    if configuration.configuration.as_ref().is_some_and(|input| {
        provider_signed::public::public_configuration(provider.configuration.clone()).as_object()
            == Some(input)
    }) {
        // The form cannot echo historical fields removed from its projection.
        configuration.configuration = None;
    }
    if !provider_signed::matches_connection(profile, &provider.provider_type, &provider.base_url)
        && present(provider.api_key.as_deref())
        && configuration.api_key.is_none()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Supply or clear the credential to configure the new signed endpoint",
        ));
    }
    provider.provider_type = provider_signed::PROVIDER_TYPE.into();
    provider.base_url.clone_from(&profile.base_url);
    provider.transcription_base_url = None;
    Ok(())
}

pub(super) fn clean_url(input: &str) -> Result<String, ApiError> {
    let text = input.trim().trim_end_matches('/');
    let url = url::Url::parse(text).map_err(|_| invalid("Invalid provider URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || text.chars().count() > 500
    {
        return Err(invalid("Invalid provider URL"));
    }
    Ok(text.to_owned())
}

fn new_provider(
    name: &str,
    provider_type: &str,
    base_url: &str,
    code: Option<&str>,
) -> Result<Provider, ApiError> {
    Ok(Provider {
        id: 0,
        name: name.into(),
        provider_type: provider_type.into(),
        base_url: if code.is_some() {
            base_url.into()
        } else {
            clean_url(base_url)?
        },
        catalog_code: code.map(str::to_owned),
        transcription_base_url: None,
        user_id: None,
        configuration: json!({}),
        subscription_acknowledged: false,
        chatgpt_configured: false,
        oauth_credentials: None,
        management_api_key: None,
        api_key: None,
        is_active: true,
        max_concurrent_calls: None,
        created_at: Utc::now(),
        updated_at: None,
    })
}

pub(super) fn preview(profile: &ProviderProfile) -> Result<Provider, ApiError> {
    new_provider(
        profile.display_name,
        profile.provider_type,
        profile.base_url,
        Some(profile.code),
    )
}

pub(super) fn signed_preview(
    profile: &provider_signed::ProviderDeclaration,
) -> Result<Provider, ApiError> {
    new_provider(
        &profile.display_name,
        provider_signed::PROVIDER_TYPE,
        &profile.base_url,
        Some(&profile.code),
    )
}

pub(super) fn encryption(state: &AppState) -> Result<&Encryption, ApiError> {
    state.encryption.as_deref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Credential encryption is unavailable",
        )
    })
}

fn encrypt(
    state: &AppState,
    value: Option<String>,
    max_length: Option<usize>,
) -> Result<Option<String>, ApiError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let encryption = encryption(state)?;
    let token = if value.starts_with("gAAAA") && encryption.decrypt(&value).is_ok() {
        value
    } else {
        encryption.encrypt(&value)
    };
    if max_length.is_some_and(|limit| token.len() > limit) {
        return Err(invalid("Provider credential exceeds the storage limit"));
    }
    Ok(Some(token))
}

pub(super) fn credential(
    state: &AppState,
    stored: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let Some(value) = stored.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if !value.starts_with("gAAAA") {
        return Ok(Some(value.to_owned()));
    }
    encryption(state)?.decrypt(value).map(Some).map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The provider credential could not be decrypted",
        )
    })
}

async fn apply_configuration(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    provider: &mut Provider,
    data: Configuration,
) -> Result<(), ApiError> {
    let profile = provider.profile();
    if let Some(profile) = profile {
        provider.provider_type = profile.provider_type.into();
        provider.base_url = profile.base_url.into();
        provider.transcription_base_url = None;
    }
    if let Some(active) = data.is_active {
        provider.is_active = active;
    }
    if let Some(mut configuration) = data.configuration {
        if provider.catalog_code.as_deref() == Some(CHATGPT) {
            // Generic settings edits must preserve the separately managed card label.
            configuration.remove("connection_label");
            if let Some(label) = provider.configuration["connection_label"].as_str() {
                configuration.insert("connection_label".into(), json!(label));
            }
        }
        provider.configuration = Value::Object(configuration);
    }
    if let Some(concurrency) = data.max_concurrent_calls {
        provider.max_concurrent_calls = Some(concurrency);
    }
    if let Some(user_id) = data.user_id {
        if user_id != provider.user_id {
            // A personal grant never transfers its bearer to another account.
            provider.oauth_credentials = None;
            provider.subscription_acknowledged = false;
        }
        provider.user_id = user_id;
    }
    if let Some(acknowledged) = data.subscription_acknowledged {
        provider.subscription_acknowledged = acknowledged;
    }
    if provider.catalog_code.as_deref() == Some(CHATGPT) {
        match provider.user_id {
            Some(owner) => {
                let active = crate::core::user::lock_active(tx, owner).await?;
                if active.is_none() {
                    return Err(invalid("The subscription owner must be an active user"));
                }
            }
            None if provider.is_active => return Err(invalid("A subscription owner is required")),
            None => (),
        }
    } else if provider.user_id.is_some() {
        return Err(invalid(
            "This provider does not accept a subscription owner",
        ));
    }
    if profile.is_some_and(|p| p.auth_type == "oauth_device") {
        provider.api_key = None;
    } else if let Some(api_key) = data.api_key {
        provider.api_key = encrypt(state, api_key, Some(500))?;
    }
    if let Some(key) = data.management_api_key {
        let key = key
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if key.is_some() && profile.is_none_or(|p| p.management_key_url.is_none()) {
            return Err(invalid(
                "This provider does not support a management credential",
            ));
        }
        provider.management_api_key = encrypt(state, key, None)?;
    }
    if provider.is_active
        && let Some(profile) = profile
        && let Some(field) = profile.configuration_fields.iter().find(|field| {
            field.required
                && match provider.configuration.get(field.key) {
                    None | Some(Value::Null) => true,
                    Some(Value::String(value)) => value.trim().is_empty(),
                    _ => false,
                }
        })
    {
        return Err(invalid(format!(
            "Missing provider configuration: {}",
            field.label
        )));
    }
    if provider.name.trim().is_empty()
        || provider.name.chars().count() > 100
        || provider.provider_type.trim().is_empty()
        || provider.provider_type.trim().eq_ignore_ascii_case("byteplus")
        || provider.provider_type.chars().count() > 50
    {
        return Err(invalid("Invalid provider name or type"));
    }
    Ok(())
}

pub(super) fn conflict(error: sqlx::Error) -> ApiError {
    match error.as_database_error().and_then(|e| e.constraint()) {
        Some("uq_llm_provider_chatgpt_owner") => ApiError::new(
            StatusCode::CONFLICT,
            "This account already has a ChatGPT connection",
        ),
        Some("uq_llm_provider_name") => invalid("A provider already uses this name"),
        Some("uq_llm_provider_catalog_code") => {
            invalid("An active connection already uses this catalog entry")
        }
        Some("uq_llm_code") => ApiError::new(
            StatusCode::CONFLICT,
            "A configured model already uses this code",
        ),
        Some("uq_llm_provider_model") => ApiError::new(
            StatusCode::CONFLICT,
            "This provider model is already configured",
        ),
        _ => error.into(),
    }
}

const RETURNING: &str = "RETURNING id, name, catalog_code, provider_type, base_url,
    transcription_base_url, api_key, management_api_key, oauth_credentials, user_id,
    subscription_acknowledged, chatgpt_configured, configuration, is_active, max_concurrent_calls, created_at, updated_at";

async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    p: &Provider,
    actor: i32,
) -> Result<Provider, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.llm_providers (name, catalog_code, provider_type, base_url, transcription_base_url,
        api_key, management_api_key, user_id, subscription_acknowledged, configuration,
        is_active, max_concurrent_calls, created_by, chatgpt_configured, oauth_credentials)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) {RETURNING}"
    ))).bind(&p.name).bind(&p.catalog_code).bind(&p.provider_type).bind(&p.base_url)
        .bind(&p.transcription_base_url).bind(&p.api_key).bind(&p.management_api_key)
        .bind(p.user_id).bind(p.subscription_acknowledged).bind(&p.configuration)
        .bind(p.is_active).bind(p.max_concurrent_calls).bind(actor)
        .bind(p.chatgpt_configured).bind(&p.oauth_credentials)
        .fetch_one(&mut **tx).await.map_err(conflict)
}

async fn persist(
    tx: &mut Transaction<'_, Postgres>,
    p: &Provider,
    actor: i32,
) -> Result<Provider, ApiError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE public.llm_providers SET name=$2, provider_type=$3, base_url=$4,
        transcription_base_url=$5, api_key=$6, management_api_key=$7, user_id=$8,
        subscription_acknowledged=$9, configuration=$10, is_active=$11,
        max_concurrent_calls=$12, oauth_credentials=$13, updated_at=now(), updated_by=$14,
        oauth_device_challenge=CASE WHEN catalog_code=$15 AND
            (NOT $11 OR NOT $9 OR user_id IS DISTINCT FROM $8)
            THEN NULL ELSE oauth_device_challenge END
        WHERE id=$1 {RETURNING}"
    )))
    .bind(p.id)
    .bind(&p.name)
    .bind(&p.provider_type)
    .bind(&p.base_url)
    .bind(&p.transcription_base_url)
    .bind(&p.api_key)
    .bind(&p.management_api_key)
    .bind(p.user_id)
    .bind(p.subscription_acknowledged)
    .bind(&p.configuration)
    .bind(p.is_active)
    .bind(p.max_concurrent_calls)
    .bind(&p.oauth_credentials)
    .bind(actor)
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_one(&mut **tx)
    .await
    .map_err(conflict)
}

async fn lock_writer_for_provider(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let code: Option<Option<String>> = sqlx::query_scalar(
        "SELECT catalog_code FROM public.llm_providers WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let code = code.flatten();
    if code.as_deref() == Some(CHATGPT) {
        personal::lock_editor(tx, actor, headers).await?;
    } else if code.as_deref().is_some_and(provider_signed::is_signed_code) {
        provider_signed::lock_writer(tx, actor, headers, EDIT).await?;
    } else {
        actor.lock_grant(tx, headers, EDIT).await?;
    }
    Ok(())
}

pub(super) async fn delete(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_writer_for_provider(&mut tx, actor, headers, id).await?;
    let provider = lock(&mut tx, headers, id).await?;
    if provider.catalog_code.as_deref() == Some(CHATGPT) {
        personal::retire(&mut tx, actor.user.id, id).await?;
        crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers", "agents", "params"]).commit(tx).await?;
        return Ok(());
    }
    let ids = sqlx::query_scalar("SELECT id FROM public.llms WHERE llm_provider_id = $1 AND deleted_at IS NULL ORDER BY id FOR UPDATE")
        .bind(id).fetch_all(&mut *tx).await?;
    super::configured_models::soft_delete(&mut tx, Some(actor.user.id), &ids).await?;
    sqlx::query("UPDATE public.llm_providers SET deleted_at=now(), deleted_by=$2 WHERE id=$1")
        .bind(id)
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers", "agents", "params"]).commit(tx).await?;
    Ok(())
}
