//! Verification of installed plugin archives and signed catalogue metadata.

pub mod activation;
pub mod admin;
mod bundles;
pub mod catalogue;
pub mod data_template_projection;
pub mod document_projection;
pub mod file_projection;
pub mod preview_projection;
mod manifest;
pub mod publication;
pub mod provider_projection;
pub mod registry;
pub mod registry_read;
pub mod remote_catalog;
pub mod revocation_worker;
pub mod service_projection;
pub mod wasm_document;
mod wasm_guest;
pub mod wasm_preview;

use std::io::{BufRead, Write};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_runtime_protocol::{receive, send};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum VerificationError {
    InvalidBundle,
    ArchiveTooLarge,
    UntrustedPublisher,
    InvalidSignature,
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(digest::digest(&digest::SHA256, bytes).as_ref())
}

fn public_key(value: &str) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    hex::decode_to_slice(value, &mut key).ok()?;
    Some(key)
}

fn verify(key: &[u8; 32], body: &[u8], signature: &[u8]) -> Result<(), VerificationError> {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(body, signature)
        .map_err(|_| VerificationError::InvalidSignature)
}

pub fn verify_archive(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), &'static str> {
    let request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid plugin archive verification request")?;
    let frame = match bundles::verify_archive(request) {
        Ok(bundle) => json!({"kind":"verified","bundle":bundle.wire()}),
        Err(code) => json!({"kind":"rejected","code":code}),
    };
    send(output, frame)
}

#[derive(Deserialize)]
struct IndexRequest {
    envelope: String,
    public_key: String,
}

pub fn verify_index(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: IndexRequest = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid plugin catalogue verification request")?;
    let key = public_key(&request.public_key).ok_or("invalid plugin catalogue public key")?;
    let envelope = STANDARD
        .decode(request.envelope)
        .map_err(|_| "invalid plugin catalogue envelope")?;
    let (signature, body) = remote_catalog::split_envelope(&envelope)?;
    let frame = match verify(&key, body, signature).and_then(|()| {
        remote_catalog::parse_index(body).map_err(|_| VerificationError::InvalidBundle)
    }) {
        Ok(_) => json!({"kind":"verified"}),
        Err(code) => json!({"kind":"rejected","code":code}),
    };
    send(output, frame)
}
