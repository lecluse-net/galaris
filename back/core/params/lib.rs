//! Native parameter projections. Secrets never cross the public listing boundary.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{BufRead, Write},
    num::NonZeroU32,
    sync::OnceLock,
};

use base64::{Engine, alphabet, engine::general_purpose};
use fernet::Fernet;
use galaris_database::{Connection, Error, PgConnection, Row, Settings, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use ring::{digest, pbkdf2};
use serde::{Deserialize, Serialize};

pub mod dbadmin;
pub mod internal_secrets;
pub mod mutation;
mod bootstrap_declarations;

const PROMPTS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/prompts.rs"));
const AUTH_SIGNING_KEY_NAME: &str = "AUTH_SECRET_KEY";
const REGISTRATION_FLAG_NAME: &str = "ALLOW_USER_REGISTRATION";

#[derive(Deserialize)]
struct Catalogue {
    domains: BTreeMap<String, [String; 2]>,
    parameters: BTreeMap<String, Declaration>,
    read_privileges: Vec<String>,
    bootstrap: BTreeMap<String, bootstrap_declarations::Declaration>,
}

#[derive(Deserialize)]
struct Declaration {
    domain: String,
    #[serde(default)]
    secret: bool,
    #[serde(default)]
    prompt: bool,
    #[serde(default)]
    display_default: bool,
    literal_default: Option<String>,
}

impl Declaration {
    fn default_for(&self, name: &str) -> Option<&str> {
        PROMPTS.iter().find_map(|(key, value)| (*key == name).then_some(*value))
            .or(self.literal_default.as_deref())
    }

    fn project(
        &self,
        name: String,
        raw: Option<String>,
        stored_digest: Option<&str>,
        encryption: &ParameterEncryption,
    ) -> Result<ParamListItem, ParamReadError> {
        let default = self.default_for(&name);
        let configured = match raw.as_deref() {
            Some(value) if self.secret && !value.is_empty() => encryption.legacy_is_configured(value)?,
            Some(value) => !value.is_empty(),
            None => false,
        };
        let prompt = self.prompt.then(|| {
            let default = default.unwrap_or("");
            PromptMetadata {
                default_value: default.to_owned(),
                customized: raw.is_some(),
                default_changed: raw.is_some()
                    && stored_digest.is_some_and(|stored| stored != prompt_digest(&name, default)),
            }
        });
        let value = if self.secret {
            None
        } else {
            raw.or_else(|| self.display_default.then_some(default).flatten().map(str::to_owned))
        };
        Ok(ParamListItem { name, value, secret: self.secret, configured, prompt })
    }
}

fn catalogue() -> Result<&'static Catalogue, ParamReadError> {
    static RESULT: OnceLock<Result<Catalogue, ()>> = OnceLock::new();
    RESULT.get_or_init(|| serde_json::from_str(include_str!("native_catalog.json")).map_err(|_| ()))
        .as_ref()
        .map_err(|_| ParamReadError::InvalidCatalogue)
}

#[derive(Debug)]
pub enum ParamReadError {
    Database(Error),
    InvalidCatalogue,
    InvalidEncryptionKey,
    InvalidSecret,
    Forbidden,
}

impl From<Error> for ParamReadError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl fmt::Display for ParamReadError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Database(_) => "parameter database operation failed",
            Self::InvalidCatalogue => "invalid packaged parameter catalogue",
            Self::InvalidEncryptionKey => "invalid parameter encryption master key",
            Self::InvalidSecret => "missing or invalid encrypted parameter",
            Self::Forbidden => "missing parameter read privileges",
        })
    }
}

impl std::error::Error for ParamReadError {}

/// Use the existing deployment key and legacy PBKDF2 derivation during coexistence.
/// This object intentionally neither implements Debug nor exposes its key as a string.
pub struct ParameterEncryption(Fernet);

impl ParameterEncryption {
    /// Reuse the deployment-derived decryptor without exporting key bytes.
    pub fn fernet(&self) -> &Fernet {
        &self.0
    }

    pub fn new(master_key: &str) -> Result<Self, ParamReadError> {
        if master_key.is_empty() {
            return Err(ParamReadError::InvalidEncryptionKey);
        }
        // Python's URL-safe decoder also accepts the standard alphabet, extra padding,
        // and skips non-ASCII-alphabet bytes. A 32-byte key always needs 43 digits + '='.
        let mut candidate = master_key.bytes().filter_map(|value| match value {
            b'+' => Some(b'-'),
            b'/' => Some(b'_'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'=' => Some(value),
            _ => None,
        });
        let encoded_prefix = candidate.by_ref().take(44).collect::<Vec<_>>();
        let decoder = general_purpose::GeneralPurpose::new(
            &alphabet::URL_SAFE,
            general_purpose::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
        );
        if let Ok(value) = decoder.decode(&encoded_prefix)
            && value.len() == 32
        {
            let canonical = general_purpose::URL_SAFE.encode(value);
            return Self::from_native_key(&canonical);
        }
        let mut key = [0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(100_000).expect("constant nonzero rounds"),
            b"genial_encryption_salt_v1",
            master_key.as_bytes(),
            &mut key,
        );
        Self::from_native_key(&general_purpose::URL_SAFE.encode(key))
    }

    fn from_native_key(value: &str) -> Result<Self, ParamReadError> {
        Fernet::new(value).map(Self).ok_or(ParamReadError::InvalidEncryptionKey)
    }

    /// Strictly decrypt the existing signing key. Never initialize or accept plaintext here.
    pub async fn auth_signing_key(&self, connection: &mut PgConnection) -> Result<String, ParamReadError> {
        let row: Option<String> = parameter_value(connection, AUTH_SIGNING_KEY_NAME).await?;
        self.decode_auth_signing_key(row.as_deref())
    }

    /// Project only the public half of the stored VAPID identity after validating
    /// the pair. An absent key is unconfigured; a corrupt one fails closed.
    pub async fn web_push_public_key(&self, connection: &mut PgConnection) -> Result<Option<String>, ParamReadError> {
        let row = parameter_value(connection, dbadmin::VAPID_KEYS).await?;
        row.as_deref()
            .map(|raw| dbadmin::validated_vapid_public(self, Some(raw)).map_err(|_| ParamReadError::InvalidSecret))
            .transpose()
    }

    /// Decode an authenticated, UTF-8 credential supplied by its owning service.
    /// This does not resolve parameters or accept plaintext as a compatibility fallback.
    pub fn decrypt_credential(&self, encoded: &str) -> Result<String, ParamReadError> {
        self.decrypt_internal_secret(Some(encoded))
    }

    /// Seal historical plaintext, leaving empty and already authenticated values byte-for-byte unchanged.
    pub fn seal_legacy_credential(&self, value: &str) -> Option<String> {
        (!value.is_empty() && self.0.decrypt(value).is_err())
            .then(|| self.0.encrypt(value.as_bytes()))
    }

    fn decrypt_internal_secret(&self, raw: Option<&str>) -> Result<String, ParamReadError> {
        let bytes = raw.and_then(|value| self.0.decrypt(value).ok()).ok_or(ParamReadError::InvalidSecret)?;
        String::from_utf8(bytes).map_err(|_| ParamReadError::InvalidSecret)
    }

    fn decode_auth_signing_key(&self, raw: Option<&str>) -> Result<String, ParamReadError> {
        let value = self.decrypt_internal_secret(raw)?;
        if value.trim().chars().count() < 32 {
            return Err(ParamReadError::InvalidSecret);
        }
        Ok(value)
    }

    fn legacy_is_configured(&self, value: &str) -> Result<bool, ParamReadError> {
        // Valid Fernet payloads must be UTF-8. Unauthenticated historical values
        // are supported as plaintext for these explicit non-internal secrets.
        match self.0.decrypt(value) {
            Ok(bytes) => Ok(!str::from_utf8(&bytes).map_err(|_| ParamReadError::InvalidSecret)?.is_empty()),
            Err(_) => Ok(!value.is_empty()),
        }
    }
}

async fn parameter_value(connection: &mut PgConnection, name: &str) -> Result<Option<String>, Error> {
    let value: Option<Option<String>> =
        query_scalar("SELECT value FROM public.params WHERE name = $1")
            .bind(name)
            .fetch_optional(connection)
            .await?;
    Ok(value.flatten())
}

/// Registration is closed by default, including before the parameter row exists.
/// Use the same accepted true spellings as the legacy validated boolean field.
pub async fn registration_enabled(connection: &mut PgConnection) -> Result<bool, Error> {
    let value = parameter_value(connection, REGISTRATION_FLAG_NAME).await?;
    Ok(matches!(value.as_deref().map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "on" | "t" | "true" | "y" | "yes")))
}

/// The same positive, per-minute administrator setting as the hybrid HTTP limiter.
pub async fn http_rate_limit_per_minute(connection: &mut PgConnection) -> Result<u64, Error> {
    let value = parameter_value(connection, "HTTP_RATE_LIMIT_PER_MINUTE").await?;
    Ok(value.as_deref().and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0).unwrap_or(1_000))
}

/// The administrator-selected public address used by the harness manager.
pub async fn harness_manager_api_url(connection: &mut PgConnection) -> Result<Option<String>, Error> {
    parameter_value(connection, "HARNESS_MANAGER_GALARIS_API_URL").await
}

/// Live byte limit shared with the historical immutable resource upload.
pub async fn memory_resource_max_bytes(connection: &mut PgConnection) -> Result<u64, Error> {
    let value = parameter_value(connection, "MEMORY_RESOURCE_MAX_BYTES").await?;
    let Some(value) = value.as_deref() else {
        return Ok(100_000_000);
    };
    mutation::integer(value)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1024..=i64::MAX as u64).contains(value))
        .ok_or_else(|| Error::Protocol("invalid memory resource byte limit".to_owned()))
}

/// Read the instance fallback used when no authenticated locale is available.
pub async fn instance_default_language(connection: &mut PgConnection) -> Result<Option<String>, Error> {
    parameter_value(connection, "DEFAULT_LANGUAGE").await
}

/// Durable, non-secret scheduling policy owned by Goal.
pub async fn goal_runtime_settings(connection: &mut PgConnection) -> Result<Option<String>, Error> {
    parameter_value(connection, "goal.runtime.settings").await
}

/// Preserve the declaration order of the existing missing-privilege response.
pub fn read_privilege_codes() -> Result<&'static [String], ParamReadError> {
    Ok(&catalogue()?.read_privileges)
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ParamsListResponse {
    pub params: Vec<ParamListItem>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ParamListItem {
    pub name: String,
    pub value: Option<String>,
    pub secret: bool,
    pub configured: bool,
    pub prompt: Option<PromptMetadata>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PromptMetadata {
    pub default_value: String,
    pub customized: bool,
    pub default_changed: bool,
}

fn prompt_digest(name: &str, default: &str) -> String {
    let default = serde_json::to_string(default).expect("serialize prompt text");
    let name = serde_json::to_string(name).expect("serialize prompt name");
    let canonical = format!(r#"{{"default":{default},"name":{name}}}"#);
    hex::encode(digest::digest(&digest::SHA256, canonical.as_bytes()))
}

fn permitted_domains<'a>(declarations: &'a Catalogue, codes: &[String]) -> BTreeSet<&'a str> {
    let codes: BTreeSet<&str> = codes.iter().map(String::as_str).collect();
    declarations.domains.iter()
        .filter_map(|(domain, required)| required.iter().any(|code| codes.contains(code.as_str()))
            .then_some(domain.as_str()))
        .collect()
}

/// Returns only declared rows readable with codes from the existing Authorize service.
/// Call inside the same read snapshot as Authorize for coherent grants and values.
pub async fn list(
    connection: &mut PgConnection,
    effective_codes: &[String],
    encryption: &ParameterEncryption,
) -> Result<ParamsListResponse, ParamReadError> {
    let declarations = catalogue()?;
    let domains = permitted_domains(declarations, effective_codes);
    if domains.is_empty() {
        return Err(ParamReadError::Forbidden);
    }
    let names = declarations.parameters.iter()
        .filter_map(|(name, declaration)| domains.contains(declaration.domain.as_str()).then_some(name.as_str()))
        .collect::<Vec<_>>();
    // Load only authorized rows. Never read internal or unregistered values here.
    let rows = query("SELECT name, value, default_digest FROM public.params WHERE name = ANY($1) ORDER BY name")
        .bind(&names)
        .fetch_all(connection)
        .await?;
    let mut params = Vec::with_capacity(rows.len());
    for row in rows {
        let name: String = row.try_get("name")?;
        let value = row.try_get("value")?;
        let stored_digest: Option<String> = row.try_get("default_digest")?;
        let declaration = declarations.parameters.get(&name).ok_or(ParamReadError::InvalidCatalogue)?;
        params.push(declaration.project(name, value, stored_digest.as_deref(), encryption)?);
    }
    Ok(ParamsListResponse { params })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    encryption_key: String,
    user_id: i32,
    role_id: Option<i32>,
}

/// Transitional adapter for the existing GET /api/params mount.
pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?).map_err(|_| "invalid params-list request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start native parameter runtime")?;
    let response: Option<ParamsListResponse> = runtime.block_on(async {
        let encryption = ParameterEncryption::from_native_key(&request.encryption_key)
            .map_err(|error| error.to_string())?;
        let database_error = |error: Error| request.database.diagnostic(&error);
        let mut connection = request.database.connect_read_only("galaris-params-list").await?;
        let mut snapshot = connection.begin().await.map_err(database_error)?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *snapshot)
            .await
            .map_err(database_error)?;
        let codes = galaris_authorize::role_privileges::effective_codes(
            &mut snapshot, request.user_id, request.role_id,
        ).await.map_err(database_error)?;
        let response = match list(&mut snapshot, &codes, &encryption).await {
            Ok(params) => Ok(Some(params)),
            Err(ParamReadError::Forbidden) => Ok(None),
            Err(ParamReadError::Database(error)) => Err(database_error(error)),
            Err(error) => Err(error.to_string()),
        }?;
        snapshot.commit().await.map_err(database_error)?;
        Ok::<_, String>(response)
    })?;
    send(output, serde_json::to_value(response).map_err(|_| "could not encode parameter response")?)
        .map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_python_keys_and_legacy_secret_values_have_the_same_meaning() {
        // Generated with Python hashlib.pbkdf2_hmac and cryptography.fernet.
        let encryption = ParameterEncryption::new("synthetic clé; long enough").unwrap();
        let token = "gAAAAABlU_EAN35W1gMTidPQJTizvC64jglslfy-4kyUr58aaXPZOLaxP71R4uBu948Y2Z5OzN1h4Nn9MIkydWqZatlV7piawKePzAV-aStw4o06VUfjc6o=";
        assert_eq!(encryption.decrypt_credential(token).unwrap(), "example-secret-value");
        assert!(matches!(encryption.decrypt_credential("legacy-plaintext"), Err(ParamReadError::InvalidSecret)));
        assert!(encryption.legacy_is_configured("legacy-plaintext").unwrap());
        assert!(!encryption.legacy_is_configured(&encryption.0.encrypt(b"")).unwrap());
        assert!(matches!(
            encryption.legacy_is_configured(&encryption.0.encrypt(&[0xFF])),
            Err(ParamReadError::InvalidSecret),
        ));
        let key = general_purpose::STANDARD.encode([255; 32]);
        let canonical = ParameterEncryption::from_native_key(&general_purpose::URL_SAFE.encode([255; 32])).unwrap();
        let direct = ParameterEncryption::new(&format!(" {key}=\n")).unwrap();
        assert_eq!(direct.0.decrypt(&canonical.0.encrypt(b"example")).unwrap(), b"example");
        assert!(matches!(ParameterEncryption::new(""), Err(ParamReadError::InvalidEncryptionKey)));
    }

    #[test]
    fn prompt_digest_preserves_python_json_and_utf8() {
        assert_eq!(
            prompt_digest("synthetic.demo", "A line\nÉté 中\t"),
            "00392079528f9e876df0e3c758c47c6f4f4ea6f528fc3478bb5dbb0f5fbed0ae",
        );
    }
}
