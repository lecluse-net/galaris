//! Own the two persistent identities that must exist before application startup.

use std::collections::BTreeMap;

use base64::{Engine as _, alphabet, engine::{DecodePaddingMode, general_purpose}};
use galaris_database::{Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::{
    dataset_merge::{self, Counts, Dataset},
    native_data::Catalogue,
};
use p256::{SecretKey, elliptic_curve::sec1::ToEncodedPoint, pkcs8::DecodePrivateKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{AUTH_SIGNING_KEY_NAME, ParameterEncryption};

pub(super) const DATASET: &str = "core.params.identity";
pub(super) const VAPID_KEYS: &str = "WEB_PUSH_VAPID_KEYS";
const MASTER_KEY: &str = "ENCRYPTION_MASTER_KEY";
const SIGNING_ERROR: &str = "The stored authentication signing key is missing or invalid; it must not be regenerated";
const VAPID_ERROR: &str = "The stored Web Push identity is invalid; it must not be regenerated";

#[derive(Deserialize, Serialize)]
struct VapidPair {
    public_key: String,
    private_key: String,
}

fn decode_base64(value: &str) -> Option<Vec<u8>> {
    // Legacy values may include URL-safe or standard digits and optional padding.
    let decoder = general_purpose::GeneralPurpose::new(
        &alphabet::URL_SAFE,
        general_purpose::GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    decoder.decode(value.replace('+', "-").replace('/', "_")).ok()
}

fn validate_vapid(value: &str) -> Result<String, String> {
    let pair: VapidPair = serde_json::from_str(value).map_err(|_| VAPID_ERROR)?;
    let scalar_or_der = decode_base64(&pair.private_key.trim().replace('\n', "")).ok_or(VAPID_ERROR)?;
    let key = if scalar_or_der.len() == 32 {
        SecretKey::from_slice(&scalar_or_der).ok()
    } else {
        SecretKey::from_pkcs8_der(&scalar_or_der).ok()
            .or_else(|| SecretKey::from_sec1_der(&scalar_or_der).ok())
    }.ok_or(VAPID_ERROR)?;
    let public = decode_base64(pair.public_key.trim()).ok_or(VAPID_ERROR)?;
    if key.public_key().to_encoded_point(false).as_bytes() != public {
        return Err(VAPID_ERROR.into());
    }
    Ok(pair.public_key.trim().to_owned())
}

pub(super) fn deployment_encryption() -> Result<ParameterEncryption, String> {
    let master = std::env::var(MASTER_KEY).map_err(|_| "Missing encryption key for parameter identity bootstrap")?;
    ParameterEncryption::new(&master).map_err(|error| error.to_string())
}

async fn stored_identities(
    database: &Settings, tx: &mut Transaction<'_, Postgres>,
) -> Result<BTreeMap<String, Option<String>>, String> {
    let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
    let rows = query("SELECT name, value FROM public.params WHERE name IN ($1, $2)")
        .bind(AUTH_SIGNING_KEY_NAME).bind(VAPID_KEYS).fetch_all(&mut **tx).await
        .map_err(|cause| error("read internal parameter identities", cause))?;
    let mut existing = BTreeMap::new();
    for row in rows {
        let name = row.try_get("name").map_err(|cause| error("read internal parameter name", cause))?;
        let value = row.try_get("value").map_err(|cause| error("read internal parameter value", cause))?;
        existing.insert(name, value);
    }
    Ok(existing)
}

pub(super) fn validate_signing(encryption: &ParameterEncryption, raw: Option<&str>) -> Result<(), String> {
    encryption.decode_auth_signing_key(raw).map(|_| ()).map_err(|_| SIGNING_ERROR.into())
}

pub(super) fn validate_vapid_secret(encryption: &ParameterEncryption, raw: Option<&str>) -> Result<(), String> {
    validated_vapid_public(encryption, raw).map(|_| ())
}

pub(super) fn validated_vapid_public(encryption: &ParameterEncryption, raw: Option<&str>) -> Result<String, String> {
    let pair = encryption.decrypt_internal_secret(raw).map_err(|_| VAPID_ERROR)?;
    validate_vapid(&pair)
}

pub(super) async fn require_existing_identities(
    database: &Settings, tx: &mut Transaction<'_, Postgres>, encryption: &ParameterEncryption,
) -> Result<(), String> {
    let existing = stored_identities(database, tx).await?;
    let missing = "The compiled DbAdmin parameter identities are missing";
    let auth = existing.get(AUTH_SIGNING_KEY_NAME).ok_or(missing)?;
    let vapid = existing.get(VAPID_KEYS).ok_or(missing)?;
    validate_signing(encryption, auth.as_deref())?;
    validate_vapid_secret(encryption, vapid.as_deref())
}

fn random_bytes(rng: &SystemRandom) -> Result<[u8; 32], String> {
    let mut bytes = [0; 32];
    rng.fill(&mut bytes).map_err(|_| "Could not generate an internal identity")?;
    Ok(bytes)
}

fn generate_vapid(rng: &SystemRandom) -> Result<String, String> {
    // Only the valid P-256 scalar subrange is admissible. Preserve the existing
    // 32-byte private and uncompressed public encoding used by the sender.
    for _ in 0..32 {
        let bytes = random_bytes(rng)?;
        if let Ok(key) = SecretKey::from_slice(&bytes) {
            let encoder = &general_purpose::URL_SAFE_NO_PAD;
            return serde_json::to_string(&VapidPair {
                public_key: encoder.encode(key.public_key().to_encoded_point(false).as_bytes()),
                private_key: encoder.encode(bytes),
            }).map_err(|_| "Could not encode the internal Web Push identity".into());
        }
    }
    Err("Could not generate an internal P-256 identity".into())
}

async fn synchronize(database: &Settings) -> Result<Counts, String> {
    let encryption = deployment_encryption()?;
    let rng = SystemRandom::new();
    dataset_merge::reconcile(database, async |tx| {
        let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
        // The global DbAdmin lock serializes normal startup; the table lock also
        // binds the existence read and the natural-key insert for direct retries.
        query("LOCK TABLE public.params IN SHARE ROW EXCLUSIVE MODE").execute(&mut **tx).await
            .map_err(|cause| error("lock internal parameter identities", cause))?;
        let existing = stored_identities(database, tx).await?;
        let signing_key = match existing.get(AUTH_SIGNING_KEY_NAME) {
            Some(raw) => {
                validate_signing(&encryption, raw.as_deref())?;
                raw.clone().ok_or(SIGNING_ERROR)?
            }
            None => encryption.0.encrypt(hex::encode(random_bytes(&rng)?).as_bytes()),
        };
        let vapid = match existing.get(VAPID_KEYS) {
            Some(raw) => {
                validate_vapid_secret(&encryption, raw.as_deref())?;
                raw.clone().ok_or(VAPID_ERROR)?
            }
            None => encryption.0.encrypt(generate_vapid(&rng)?.as_bytes()),
        };
        let rows = [(AUTH_SIGNING_KEY_NAME, signing_key), (VAPID_KEYS, vapid)]
            .into_iter().map(|(name, value)| {
                Map::from_iter([("name".into(), Value::from(name)), ("value".into(), Value::from(value))])
            }).collect();
        Ok(Dataset {
            table: "params".into(), natural_key: vec!["name".into()], rows,
            update_columns: Some(Vec::new()), update_only_null: false, delete_missing: false,
        })
    }).await
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_dataset(DATASET, DATASET, &["core.authorize.admin_grants"], true, synchronize)?;
    super::bootstrap_declarations::register(catalogue)
}
