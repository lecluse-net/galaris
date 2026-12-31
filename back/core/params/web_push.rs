//! Owns the sealed VAPID identity, not Web Push subscriptions or delivery.

use std::fmt;

use base64::{
    Engine,
    engine::{
        DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::URL_SAFE_NO_PAD,
    },
};
use p256::{
    NistP256, PublicKey, SecretKey,
    ecdsa::{Signature, SigningKey, signature::Signer},
    elliptic_curve::{ALGORITHM_OID, sec1::ToEncodedPoint, zeroize::Zeroizing},
    pkcs8::{AssociatedOid, PrivateKeyInfo},
};
use sec1::{EcParameters, EcPrivateKey};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, PgExecutor, PgPool};
use subtle::ConstantTimeEq;

use crate::core::crypto::Encryption;

pub(super) const KEY_NAME: &str = "WEB_PUSH_VAPID_KEYS";

const LEGACY_BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

#[derive(Debug)]
pub(crate) enum Error {
    InvalidStoredIdentity,
    Entropy,
    Signing,
    Database(sqlx::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidStoredIdentity => {
                "The stored Web Push identity is invalid and was preserved"
            }
            Self::Entropy => "Could not generate the Web Push identity",
            Self::Signing => "Could not sign the Web Push authentication input",
            Self::Database(_) => "Could not access the persistent Web Push identity",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// Consumers can publish the application server key and sign an ES256 JWS
/// input. There is deliberately no accessor for the private scalar.
pub(crate) struct Identity {
    public_key: String,
    signing_key: SigningKey,
}

impl Identity {
    /// Base64url-encoded uncompressed P-256 point. Keep the historical spelling.
    pub(crate) fn public_key(&self) -> &str {
        &self.public_key
    }

    /// Return `r || s`, suitable for the ES256 JSON Web Signature wire format.
    pub(crate) fn sign_es256(&self, signing_input: &[u8]) -> Result<[u8; 64], Error> {
        let signature: Signature = self
            .signing_key
            .try_sign(signing_input)
            .map_err(|_| Error::Signing)?;
        Ok(signature.to_bytes().into())
    }

    fn generate() -> Result<Self, Error> {
        let mut candidate = Zeroizing::new([0_u8; 32]);
        // Rejection sampling produces an unbiased nonzero scalar and avoids
        // accepting a key when the system's random generator fails.
        for _ in 0..8 {
            getrandom::fill(&mut candidate[..]).map_err(|_| Error::Entropy)?;
            if let Ok(secret) = SecretKey::from_slice(&candidate[..]) {
                let point = secret.public_key().to_encoded_point(false);
                return Ok(Self {
                    public_key: URL_SAFE_NO_PAD.encode(point.as_bytes()),
                    signing_key: SigningKey::from(&secret),
                });
            }
        }
        Err(Error::Entropy)
    }

    fn seal(&self, encryption: &Encryption) -> String {
        let private = Zeroizing::new(self.signing_key.to_bytes());
        let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(&private[..]));
        let plain = Zeroizing::new(
            serde_json::to_string(&StoredPair {
                public_key: self.public_key(),
                private_key: encoded.as_str(),
            })
            .expect("a pair of strings always serializes"),
        );
        encryption.encrypt(&plain)
    }
}

#[derive(Deserialize, Serialize)]
struct StoredPair<T, S> {
    public_key: T,
    private_key: S,
}

struct PrivateText(Zeroizing<String>);

impl<'de> Deserialize<'de> for PrivateText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|key| Self(Zeroizing::new(key)))
    }
}

fn decode_sec1(der: &[u8], curve_known: bool) -> Option<SecretKey> {
    let key = EcPrivateKey::try_from(der).ok()?;
    match key.parameters {
        Some(EcParameters::NamedCurve(oid)) if oid == NistP256::OID => {}
        None if curve_known => {}
        _ => return None,
    }
    // RustCrypto additionally checks the optional public point inside SEC1.
    SecretKey::try_from(key).ok()
}

fn decode_private(raw: &[u8]) -> Option<SecretKey> {
    if raw.len() == 32 {
        return SecretKey::from_slice(raw).ok();
    }
    if let Ok(info) = PrivateKeyInfo::try_from(raw) {
        info.algorithm
            .assert_oids(ALGORITHM_OID, NistP256::OID)
            .ok()?;
        let secret = decode_sec1(info.private_key, true)?;
        if let Some(public) = info.public_key {
            if PublicKey::from_sec1_bytes(public).ok()? != secret.public_key() {
                return None;
            }
        }
        return Some(secret);
    }
    decode_sec1(raw, false)
}

fn decode_legacy(value: &str) -> Option<Zeroizing<Vec<u8>>> {
    // Python's base64 decoder with alternate characters accepts the ordinary
    // alphabet too. Never normalize the stored public key or rewrite the row.
    let standard = Zeroizing::new(
        value
            .bytes()
            .map(|byte| match byte {
                b'-' => b'+',
                b'_' => b'/',
                other => other,
            })
            .collect::<Vec<_>>(),
    );
    let mut decoded = Zeroizing::new(Vec::new());
    LEGACY_BASE64.decode_vec(&standard[..], &mut decoded).ok()?;
    Some(decoded)
}

fn unseal(ciphertext: Option<&str>, encryption: &Encryption) -> Result<Identity, Error> {
    let invalid = || Error::InvalidStoredIdentity;
    let plain = Zeroizing::new(
        encryption
            .decrypt(ciphertext.ok_or_else(invalid)?)
            .map_err(|_| invalid())?,
    );
    let stored: StoredPair<String, PrivateText> =
        serde_json::from_str(&plain).map_err(|_| invalid())?;
    let public = stored.public_key.trim();
    let public_bytes = decode_legacy(public).ok_or_else(invalid)?;
    let encoded = Zeroizing::new(stored.private_key.0.trim().replace('\n', ""));
    let private = decode_legacy(&encoded).ok_or_else(invalid)?;
    let secret = decode_private(&private).ok_or_else(invalid)?;
    let expected = secret.public_key().to_encoded_point(false);
    if !bool::from(expected.as_bytes().ct_eq(&public_bytes)) {
        return Err(invalid());
    }
    Ok(Identity {
        public_key: public.to_owned(),
        signing_key: SigningKey::from(&secret),
    })
}

async fn stored<'e>(database: impl PgExecutor<'e>) -> Result<Option<Option<String>>, Error> {
    // Row absence is distinct from an existing but corrupted NULL secret.
    Ok(
        sqlx::query_scalar("SELECT value FROM public.params WHERE name = $1")
            .bind(KEY_NAME)
            .fetch_optional(database)
            .await?,
    )
}

/// A durable delivery signs with the current identity and walks away instead
/// of rotating it. The caller's transaction keeps key replacement ordered
/// with the signed effect; contention must not hold that delivery open.
pub(crate) async fn read_locked(
    db: &mut PgConnection,
    encryption: &Encryption,
) -> Result<Option<Identity>, Error> {
    let value: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name=$1 FOR SHARE NOWAIT")
            .bind(KEY_NAME)
            .fetch_optional(db)
            .await?;
    value
        .map(|sealed| unseal(sealed.as_deref(), encryption))
        .transpose()
}

/// Call when starting the real Chat Push transport. A failed validation never
/// overwrites or backfills an existing row, even when the value is NULL.
pub(crate) async fn load_or_initialize(
    pool: &PgPool,
    encryption: &Encryption,
) -> Result<Identity, Error> {
    let mut transaction = pool.begin().await?;
    // The losing INSERT must see the winning row in its next statement, even
    // when the pool has a different default isolation level.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *transaction)
        .await?;
    let identity = if let Some(value) = stored(&mut *transaction).await? {
        unseal(value.as_deref(), encryption)?
    } else {
        let candidate = Identity::generate()?;
        let inserted = sqlx::query(
            "INSERT INTO public.params(name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING",
        )
        .bind(KEY_NAME)
        .bind(candidate.seal(encryption))
        .execute(&mut *transaction)
        .await?;
        if inserted.rows_affected() == 1 {
            candidate
        } else {
            let winner = stored(&mut *transaction)
                .await?
                .ok_or(Error::InvalidStoredIdentity)?;
            unseal(winner.as_deref(), encryption)?
        }
    };
    transaction.commit().await?;
    Ok(identity)
}

/// Initialize the identity in the application catalogue transaction.
/// Never mint a replacement if existing devices may still depend on it.
pub(crate) async fn prepare_startup(
    connection: &mut PgConnection,
    encryption: &Encryption,
) -> Result<(), Error> {
    if let Some(value) = stored(&mut *connection).await? {
        unseal(value.as_deref(), encryption)?;
        return Ok(());
    }
    // Keep subscription writes out of the absence check and initialization.
    sqlx::query("LOCK TABLE public.chat_push_subscriptions IN SHARE MODE")
        .execute(&mut *connection)
        .await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.chat_push_subscriptions)")
        .fetch_one(&mut *connection)
        .await?
    {
        return Err(Error::InvalidStoredIdentity);
    }
    let candidate = Identity::generate()?;
    sqlx::query("INSERT INTO public.params(name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING")
        .bind(KEY_NAME)
        .bind(candidate.seal(encryption))
        .execute(&mut *connection)
        .await?;
    let value = stored(connection).await?.ok_or(Error::InvalidStoredIdentity)?;
    unseal(value.as_deref(), encryption)?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/web_push/mod.rs"]
mod tests;
