//! A Galaris-signed request answers precisely one challenge on the SSH channel.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use std::fmt;

const HEADER: &[u8] = br#"{"alg":"EdDSA","typ":"galaris-exec+jwt"}"#;
const MAX_LIFETIME_SECONDS: u64 = 30;
const MAX_CLOCK_SKEW_SECONDS: u64 = 5;

#[derive(Debug)]
pub struct AuthenticationError;

impl fmt::Display for AuthenticationError {
    fn fmt(&self, message: &mut fmt::Formatter<'_>) -> fmt::Result {
        message.write_str("The galaris-exec authorization is invalid")
    }
}

impl std::error::Error for AuthenticationError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    aud: String,
    jti: String,
    iat: u64,
    exp: u64,
    argv: Vec<String>,
    stdin: String,
}

pub struct AuthorizedCommand {
    pub argv: Vec<String>,
    pub stdin: Vec<u8>,
}

/// Consumed by verification, including on failure. Each process authorizes at most one command.
pub struct Challenge(String);

impl Challenge {
    pub fn new() -> Result<Self, AuthenticationError> {
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).map_err(|_| AuthenticationError)?;
        Ok(Self(URL_SAFE_NO_PAD.encode(nonce)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn authorize(
        self,
        key: &VerifyingKey,
        installation: &str,
        token: &str,
        now: u64,
    ) -> Result<AuthorizedCommand, AuthenticationError> {
        let (signed, signature) = token.rsplit_once('.').ok_or(AuthenticationError)?;
        let (header, claims) = signed.split_once('.').ok_or(AuthenticationError)?;
        if header != URL_SAFE_NO_PAD.encode(HEADER) {
            return Err(AuthenticationError);
        }
        let signature = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| AuthenticationError)?;
        let signature = Signature::from_slice(&signature).map_err(|_| AuthenticationError)?;
        key.verify_strict(signed.as_bytes(), &signature)
            .map_err(|_| AuthenticationError)?;

        let claims = URL_SAFE_NO_PAD
            .decode(claims)
            .map_err(|_| AuthenticationError)?;
        let claims: Claims = serde_json::from_slice(&claims).map_err(|_| AuthenticationError)?;
        if claims.aud != installation
            || claims.jti != self.0
            || claims.exp <= now
            || claims.iat > now.saturating_add(MAX_CLOCK_SKEW_SECONDS)
            || claims.exp <= claims.iat
            || claims.exp - claims.iat > MAX_LIFETIME_SECONDS
            || claims.argv.is_empty()
            || claims.argv.iter().any(|arg| arg.contains('\0'))
        {
            return Err(AuthenticationError);
        }
        let stdin = URL_SAFE_NO_PAD
            .decode(claims.stdin)
            .map_err(|_| AuthenticationError)?;
        Ok(AuthorizedCommand {
            argv: claims.argv,
            stdin,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn sign(key: &SigningKey, claims: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(HEADER);
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let data = format!("{header}.{encoded}");
        let signature = URL_SAFE_NO_PAD.encode(key.sign(data.as_bytes()).to_bytes());
        format!("{data}.{signature}")
    }

    #[test]
    fn large_console_commands_are_verified_over_the_entire_signed_request() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let challenge = Challenge::new().unwrap();
        let data = json!({"command":format!("true #{}", "x".repeat(80_000))}).to_string();
        let token = sign(
            &key,
            json!({
                "aud":"installation", "jti":challenge.as_str(), "iat":100, "exp":130,
                "argv":["console", "start"], "stdin":URL_SAFE_NO_PAD.encode(data.as_bytes())
            }),
        );
        assert!(token.len() > 128 * 1024);
        let verified = challenge
            .authorize(&key.verifying_key(), "installation", &token, 105)
            .unwrap();
        assert_eq!(verified.stdin, data.as_bytes());
    }

    #[test]
    fn only_the_current_key_can_authorize_the_exact_request_for_this_session() {
        let old_key = SigningKey::from_bytes(&[1; 32]);
        let active_key = SigningKey::from_bytes(&[2; 32]);
        let installation = "synthetic-installation";
        let challenge = Challenge::new().unwrap();
        let claims = json!({
            "aud": installation, "jti": challenge.as_str(), "iat": 100, "exp": 130,
            "argv": ["write", "--run-id", "synthetic-run"],
            "stdin": URL_SAFE_NO_PAD.encode(b"input\n"),
        });
        let token = sign(&active_key, claims.clone());
        let verified = Challenge(challenge.0.clone())
            .authorize(&active_key.verifying_key(), installation, &token, 105)
            .unwrap();
        assert_eq!(verified.argv, ["write", "--run-id", "synthetic-run"]);
        assert_eq!(verified.stdin, b"input\n");

        let old_token = sign(&old_key, claims.clone());
        let changed = token.replace(
            &URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()),
            &URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"argv": ["stop"]})).unwrap()),
        );
        for (audience, request, now) in [
            (installation, &old_token, 105),
            (installation, &changed, 105),
            ("another-installation", &token, 105),
            (installation, &token, 130),
            (installation, &token, 90),
        ] {
            assert!(
                Challenge(challenge.0.clone())
                    .authorize(&active_key.verifying_key(), audience, request, now)
                    .is_err()
            );
        }
        assert!(
            Challenge::new()
                .unwrap()
                .authorize(&active_key.verifying_key(), installation, &token, 105)
                .is_err()
        );
    }
}
