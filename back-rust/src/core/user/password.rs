use std::collections::BTreeSet;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

use crate::core::http::ApiError;

pub(super) fn random_token<const N: usize>() -> Result<String, ApiError> {
    let mut random = [0; N];
    getrandom::fill(&mut random).map_err(|_| ApiError::internal())?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

pub(super) async fn verify(password: &str, hash: &str) -> Result<bool, ApiError> {
    let password = password.to_owned();
    let hash = hash.to_owned();
    tokio::task::spawn_blocking(move || {
        // Python accepts exactly 72 UTF-8 bytes. bcrypt's non-truncating
        // helper counts the terminating NUL as a 73rd byte in that case.
        password.len() <= 72 && bcrypt::verify(password, &hash).unwrap_or(false)
    })
    .await
    .map_err(|_| ApiError::internal())
}

pub(super) async fn hash(password: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || bcrypt::hash(password, bcrypt::DEFAULT_COST))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|_| ApiError::internal())
}

pub(super) fn validate(value: &str) -> Result<(), ApiError> {
    let invalid = |kind, msg| ApiError::body_validation("password", kind, msg);
    // Match the request schema before checking the bcrypt byte limit. These
    // are distinct errors for consumers that attach validation to the field.
    let length = value.chars().count();
    if length < 12 {
        return Err(invalid(
            "string_too_short",
            "String should have at least 12 characters",
        ));
    }
    if length > 72 {
        return Err(invalid(
            "string_too_long",
            "String should have at most 72 characters",
        ));
    }
    if value.len() > 72 {
        return Err(invalid(
            "value_error",
            "Value error, Password must not exceed 72 UTF-8 bytes",
        ));
    }
    let lower: Vec<char> = value.to_lowercase().chars().collect();
    let compact: String = lower
        .iter()
        .copied()
        .filter(|ch| ch.is_alphanumeric())
        .collect();
    let repeated = (1..=4).any(|period| {
        lower.len().is_multiple_of(period)
            && lower
                .iter()
                .zip(lower.iter().cycle().skip(period))
                .all(|(a, b)| a == b)
    });
    let common = [
        "password",
        "passw0rd",
        "motdepasse",
        "qwerty",
        "azerty",
        "letmein",
        "admin",
    ]
    .iter()
    .any(|prefix| {
        compact
            .strip_prefix(prefix)
            .is_some_and(|tail| tail.bytes().all(|ch| ch.is_ascii_digit()))
    });
    if value.trim().chars().collect::<BTreeSet<_>>().len() < 4
        || repeated
        || common
        || (!compact.is_empty()
            && ("012345678901234567890123456789".contains(&compact)
                || "abcdefghijklmnopqrstuvwxyz".contains(&compact)))
    {
        return Err(invalid(
            "value_error",
            "Value error, Choose a less predictable password",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_utf8_length_and_predictability() {
        for value in [
            "abcdabcdabcd",
            "abcdefghijkl",
            "M o t D e P a s s e 123",
            "012345678901",
            &"éA9!".repeat(18),
        ] {
            assert!(validate(value).is_err());
        }
        assert!(validate("Une-Chouette!clé23").is_ok());
    }

    #[tokio::test]
    async fn verifies_full_72_byte_password_but_never_truncates_longer_input() {
        let password = "UnMot-de-passe!".repeat(5);
        let password = &password[..72];
        let hash = bcrypt::hash(password, 4).unwrap();
        assert!(verify(password, &hash).await.unwrap());
        assert!(!verify(&format!("{password}x"), &hash).await.unwrap());
    }
}
