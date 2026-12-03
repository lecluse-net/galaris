//! TOTP and recovery credentials used by User's locked authentication flow.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use ring::hmac;
use serde::Deserialize;
use serde_json::json;
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Request {
    Verify {
        totp: Option<Totp>,
        recovery: Option<Recovery>,
    },
    HashRecovery {
        key: String,
        codes: Vec<String>,
    },
}

#[derive(Deserialize)]
struct Totp {
    key_hex: String,
    code: String,
    current: i64,
    last_counter: Option<i64>,
}

#[derive(Deserialize)]
struct Recovery {
    key: String,
    code: String,
    hashes: Vec<String>,
}

impl Totp {
    fn accepted_counter(&self) -> Result<Option<i64>, &'static str> {
        if !is_totp(&self.code) {
            return Ok(None);
        }
        let secret = hex::decode(&self.key_hex).map_err(|_| "invalid TOTP key")?;
        Ok(accepted_counter(&secret, &self.code, self.current, self.last_counter))
    }
}

impl Recovery {
    fn accepted_index(&self) -> Option<usize> {
        accepted_index(&self.key, &self.code, &self.hashes)
    }
}

fn is_totp(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
}

fn accepted_counter(key: &[u8], code: &str, current: i64, last_counter: Option<i64>) -> Option<i64> {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    let first = current.saturating_sub(1).max(0);
    let last = current.saturating_add(1);
    (first..=last).find(|counter| {
        if last_counter.is_some_and(|previous| *counter <= previous) {
            return false;
        }
        let digest = hmac::sign(&key, &counter.to_be_bytes());
        let bytes = digest.as_ref();
        let offset = usize::from(bytes[19] & 15);
        let full = u32::from_be_bytes([
            bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3],
        ]) & 0x7fff_ffff;
        bool::from(format!("{:06}", full % 1_000_000).as_bytes().ct_eq(code.as_bytes()))
    })
}

fn accepted_index(key: &str, code: &str, hashes: &[String]) -> Option<usize> {
    let digest = recovery_hash(&recovery_key(key), code);
    hashes.iter().position(|stored| bool::from(stored.as_bytes().ct_eq(digest.as_bytes())))
}

pub(super) enum LoginCode {
    Totp(i32),
    Recovery(usize),
}

pub(super) fn check_login_code(
    secret: &str,
    code: &str,
    last_counter: Option<i32>,
    unix_seconds: i64,
    signing_key: &str,
    recovery_hashes: &[String],
) -> Result<Option<LoginCode>, &'static str> {
    let normalized = code.trim().replace(' ', "");
    if is_totp(&normalized) {
        let mut encoded = secret.to_ascii_uppercase();
        let padding = (8 - encoded.len() % 8) % 8;
        encoded.extend(std::iter::repeat_n('=', padding));
        let secret = data_encoding::BASE32.decode(encoded.as_bytes()).map_err(|_| "invalid TOTP key")?;
        if let Some(counter) = accepted_counter(&secret, &normalized, unix_seconds / 30, last_counter.map(i64::from)) {
            return i32::try_from(counter).map(LoginCode::Totp).map(Some).map_err(|_| "invalid TOTP counter");
        }
    }
    if recovery_hashes.is_empty() {
        return Ok(None);
    }
    let code: String = code.chars().flat_map(char::to_uppercase).filter(|value| value.is_alphanumeric()).collect();
    Ok(accepted_index(signing_key, &code, recovery_hashes).map(LoginCode::Recovery))
}

fn recovery_key(secret: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes())
}

fn recovery_hash(key: &hmac::Key, normalized: &str) -> String {
    hex::encode(hmac::sign(key, normalized.as_bytes()).as_ref())
}

pub(super) fn hash_recovery_codes(key: &str, normalized: &[String]) -> Vec<String> {
    let key = recovery_key(key);
    normalized.iter().map(|code| recovery_hash(&key, code)).collect()
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid MFA request")?;
    let result = match request {
        Request::Verify { totp, recovery } => {
            let counter = totp
                .as_ref()
                .map(Totp::accepted_counter)
                .transpose()?
                .flatten();
            let recovery_index = if counter.is_none() {
                recovery.as_ref().and_then(Recovery::accepted_index)
            } else {
                None
            };
            json!({"counter": counter, "recovery_index": recovery_index})
        }
        Request::HashRecovery { key, codes } => {
            json!(hash_recovery_codes(&key, &codes))
        }
    };
    send(output, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_a_known_totp_and_refuses_its_replay() {
        let mut totp = Totp {
            key_hex: hex::encode(b"12345678901234567890"),
            code: "287082".into(),
            current: 2,
            last_counter: None,
        };
        assert_eq!(totp.accepted_counter(), Ok(Some(1)));
        totp.last_counter = Some(1);
        assert_eq!(totp.accepted_counter(), Ok(None));
        totp.current = 3;
        totp.last_counter = None;
        assert_eq!(totp.accepted_counter(), Ok(None));
    }

    #[test]
    fn stored_totp_and_recovery_formats_match_the_browser_login_contract() {
        let secret = "gezdgnbvgy3tqojqgezdgnbvgy3tqojq";
        let key = "synthetic-signing-key-not-for-production";
        let hash = recovery_hash(&recovery_key(key), "AB01CD23EF456789");
        let hashes = [hash];
        let check = |code, last| check_login_code(secret, code, last, 60, key, &hashes).unwrap();
        assert!(matches!(check(" 287 082 ", None), Some(LoginCode::Totp(1))));
        assert!(check("287082", Some(1)).is_none());
        assert!(matches!(check("ab01-cd23 ef45-6789", Some(1)), Some(LoginCode::Recovery(0))));
    }
}
