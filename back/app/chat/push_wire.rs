//! RFC 8291 Web Push framing and RFC 8292 VAPID authorization, without I/O.

use axum::http::{HeaderMap, HeaderValue, header};
use base64::{
    Engine,
    engine::{
        DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::URL_SAFE_NO_PAD,
    },
};
use p256::elliptic_curve::zeroize::Zeroizing;
use ring::{
    aead, agreement, hkdf,
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use url::Url;

use super::{push_delivery::Dispatch, push_service};
use crate::core::params::{crypto::Encryption, web_push::Identity};

// RFC 8030 §7.2 guarantees support up to this size. Providers may accept more.
#[cfg(test)]
const GUARANTEED_BODY_BYTES: usize = 4096;
const RECORD_SIZE: u32 = 4096;
const SALT_LEN: usize = 16;
const POINT_LEN: usize = 65;
const HEADER_LEN: usize = SALT_LEN + 4 + 1 + POINT_LEN;
const VAPID_VALID_FOR_SECONDS: i64 = 12 * 60 * 60;
const VAPID_JOSE_HEADER: &[u8] = br#"{"alg":"ES256","typ":"JWT"}"#;
const LEGACY_BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Error {
    InvalidDevice,
    InvalidSubject,
    InvalidTime,
    PayloadTooLarge,
    Entropy,
    Encryption,
    Signing,
}

// The push URI embeds a device credential and must not appear in debug output.
pub(super) struct Envelope {
    pub endpoint: Url,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// Open the minimum device material and create a fresh envelope for a single
/// authorized dispatch. The caller must enforce connection and redirect policy.
pub(super) fn envelope(
    dispatch: &Dispatch,
    encryption: &Encryption,
    identity: &Identity,
    subject: &str,
    now: i64,
    payload: &[u8],
) -> Result<Envelope, Error> {
    let open = |sealed: &str| {
        encryption
            .decrypt(sealed)
            .map(Zeroizing::new)
            .map_err(|_| Error::InvalidDevice)
    };
    let address = open(&dispatch.endpoint_encrypted)?;
    let endpoint = push_service::endpoint(&address)
        .and_then(|value| Url::parse(value).ok())
        .filter(|value| value.fragment().is_none() && value.port() != Some(0))
        .ok_or(Error::InvalidDevice)?;
    let public = open(&dispatch.p256dh_encrypted)?;
    let auth = open(&dispatch.auth_encrypted)?;
    let client_public = decode(&public)?;
    let auth_secret = decode(&auth)?;
    let body = encrypt(payload, &client_public, &auth_secret)?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        authorization(identity, &endpoint, subject, now)?,
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::CONTENT_ENCODING,
        HeaderValue::from_static("aes128gcm"),
    );
    headers.insert("ttl", HeaderValue::from_static("86400"));
    Ok(Envelope {
        endpoint,
        headers,
        body,
    })
}

fn decode(value: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    // Historical subscription and identity encodings may use either alphabet.
    let value = Zeroizing::new(
        value
            .trim()
            .bytes()
            .map(|byte| match byte {
                b'-' => b'+',
                b'_' => b'/',
                other => other,
            })
            .collect::<Vec<_>>(),
    );
    let mut decoded = Zeroizing::new(Vec::new());
    LEGACY_BASE64
        .decode_vec(&value[..], &mut decoded)
        .map_err(|_| Error::InvalidDevice)?;
    Ok(decoded)
}

fn encrypt(payload: &[u8], client_public: &[u8], auth: &[u8]) -> Result<Vec<u8>, Error> {
    if client_public.len() != POINT_LEN || client_public[0] != 4 || auth.len() != 16 {
        return Err(Error::InvalidDevice);
    }
    let random = SystemRandom::new();
    let mut salt = [0; SALT_LEN];
    random.fill(&mut salt).map_err(|_| Error::Entropy)?;
    let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &random)
        .map_err(|_| Error::Entropy)?;
    let public = private
        .compute_public_key()
        .map_err(|_| Error::Encryption)?;
    let key_id = public.as_ref().try_into().map_err(|_| Error::Encryption)?;
    let client = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, client_public);
    agreement::agree_ephemeral(private, &client, |shared| {
        encode_record(payload, shared, auth, client_public, key_id, &salt)
    })
    .map_err(|_| Error::InvalidDevice)?
}

fn encode_record(
    payload: &[u8],
    shared: &[u8],
    auth: &[u8],
    client_public: &[u8],
    server_public: &[u8; POINT_LEN],
    salt: &[u8; SALT_LEN],
) -> Result<Vec<u8>, Error> {
    // RFC 8291 requires one record. The final ciphertext must be shorter than rs.
    let record_size = payload
        .len()
        .checked_add(2 + aead::MAX_TAG_LEN)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(Error::PayloadTooLarge)?
        .max(RECORD_SIZE);
    let first = hkdf::Salt::new(hkdf::HKDF_SHA256, auth).extract(shared);
    let ikm = expand::<32>(&first, &[b"WebPush: info\0", client_public, server_public])?;
    let second = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&ikm[..]);
    let key = expand::<16>(&second, &[b"Content-Encoding: aes128gcm\0"])?;
    let nonce = expand::<12>(&second, &[b"Content-Encoding: nonce\0"])?;
    let key = aead::UnboundKey::new(&aead::AES_128_GCM, &key[..])
        .map(aead::LessSafeKey::new)
        .map_err(|_| Error::Encryption)?;
    let mut record = Zeroizing::new(Vec::with_capacity(payload.len() + 1 + aead::MAX_TAG_LEN));
    record.extend_from_slice(payload);
    record.push(2);
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(*nonce),
        aead::Aad::empty(),
        &mut *record,
    )
    .map_err(|_| Error::Encryption)?;
    let mut body = Vec::with_capacity(HEADER_LEN + record.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&record_size.to_be_bytes());
    body.push(POINT_LEN as u8);
    body.extend_from_slice(server_public);
    body.extend_from_slice(&record);
    Ok(body)
}

fn expand<const N: usize>(prk: &hkdf::Prk, info: &[&[u8]]) -> Result<Zeroizing<[u8; N]>, Error> {
    struct Output(usize);
    impl hkdf::KeyType for Output {
        fn len(&self) -> usize {
            self.0
        }
    }
    let mut value = Zeroizing::new([0; N]);
    prk.expand(info, Output(N))
        .and_then(|key| key.fill(&mut value[..]))
        .map_err(|_| Error::Encryption)?;
    Ok(value)
}

#[derive(Serialize)]
struct Claims<'a> {
    aud: String,
    exp: i64,
    sub: &'a str,
}

fn authorization(
    identity: &Identity,
    endpoint: &Url,
    subject: &str,
    now: i64,
) -> Result<HeaderValue, Error> {
    let subject_url = Url::parse(subject).map_err(|_| Error::InvalidSubject)?;
    if !match subject_url.scheme() {
        "mailto" => subject_url.path().contains('@'),
        "https" => {
            subject_url.host().is_some()
                && subject_url.username().is_empty()
                && subject_url.password().is_none()
        }
        _ => false,
    } {
        return Err(Error::InvalidSubject);
    }
    let expires = now
        .checked_add(VAPID_VALID_FOR_SECONDS)
        .filter(|_| now >= 0)
        .ok_or(Error::InvalidTime)?;
    let claims = serde_json::to_vec(&Claims {
        aud: endpoint.origin().unicode_serialization(),
        exp: expires,
        sub: subject,
    })
    .map_err(|_| Error::Signing)?;
    let signing = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(VAPID_JOSE_HEADER),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let signature = identity
        .sign_es256(signing.as_bytes())
        .map_err(|_| Error::Signing)?;
    let public_key = decode(identity.public_key()).map_err(|_| Error::Signing)?;
    let value = format!(
        "vapid t={signing}.{}, k={}",
        URL_SAFE_NO_PAD.encode(signature),
        URL_SAFE_NO_PAD.encode(&*public_key)
    );
    let mut header = HeaderValue::from_str(&value).map_err(|_| Error::Signing)?;
    header.set_sensitive(true);
    Ok(header)
}

#[cfg(test)]
#[path = "tests/push_wire/mod.rs"]
mod tests;
