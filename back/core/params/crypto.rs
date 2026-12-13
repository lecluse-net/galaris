use base64::{Engine, engine::general_purpose::URL_SAFE};
use fernet::Fernet;
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha256;

// Fernet binary tokens contain a version byte, timestamp, IV, at least one
// ciphertext block and an HMAC. Check the encoding for legacy plaintext;
// this function does not authenticate the token.
pub(super) fn looks_encrypted(value: &str) -> bool {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let payload = value.trim_end_matches('=');
    if payload.len() < 98 || !payload.starts_with('g') {
        return false;
    }
    URL_SAFE_NO_PAD.decode(payload).is_ok_and(|bytes| {
        bytes.len() >= 73 && bytes[0] == 0x80 && (bytes.len() - 57).is_multiple_of(16)
    })
}

#[derive(Clone)]
pub struct Encryption {
    fernet: Fernet,
    authentication: Hmac<Sha256>,
}

impl Encryption {
    pub fn from_master_key(master_key: Option<&str>, is_dev: bool) -> Result<Self, &'static str> {
        let master_key = master_key
            .filter(|key| !key.is_empty())
            .ok_or("ENCRYPTION_MASTER_KEY is required")?;
        if !is_dev && master_key.trim().chars().count() < 32 {
            return Err("ENCRYPTION_MASTER_KEY must contain at least 32 characters");
        }
        // Python accepts both Base64 alphabets when decoding a direct Fernet
        // key. Normalize only for Fernet; PBKDF2 and keyed authentication
        // must continue to use the original configuration bytes.
        let direct = Fernet::new(master_key).or_else(|| {
            let normalized = master_key.replace('+', "-").replace('/', "_");
            Fernet::new(&normalized)
        });
        let fernet = match direct {
            Some(fernet) => fernet,
            None => {
                let mut key = [0; 32];
                pbkdf2_hmac::<Sha256>(
                    master_key.as_bytes(),
                    b"genial_encryption_salt_v1",
                    100_000,
                    &mut key,
                );
                Fernet::new(&URL_SAFE.encode(key)).ok_or("Could not derive the encryption key")?
            }
        };
        let authentication = Hmac::<Sha256>::new_from_slice(master_key.as_bytes())
            .map_err(|_| "Could not initialize keyed authentication")?;
        Ok(Self {
            fernet,
            authentication,
        })
    }

    pub fn encrypt(&self, value: &str) -> String {
        if value.is_empty() {
            String::new()
        } else {
            self.fernet.encrypt(value.as_bytes())
        }
    }

    pub fn decrypt(&self, value: &str) -> Result<String, &'static str> {
        if value.is_empty() {
            return Ok(String::new());
        }
        let plain = self
            .fernet
            .decrypt(value)
            .map_err(|_| "Encrypted data cannot be authenticated with the configured master key")?;
        String::from_utf8(plain).map_err(|_| "Encrypted data is not UTF-8")
    }

    /// Authenticate canonical data with a caller-specific domain, using the
    /// configured key spelling shared by the Python authorization journal.
    pub(crate) fn authenticate(&self, domain: &[u8], canonical: &[u8]) -> [u8; 32] {
        let mut authentication = self.authentication.clone();
        authentication.update(domain);
        authentication.update(canonical);
        authentication.finalize().into_bytes().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_tokens_created_by_python_for_both_supported_master_key_forms() {
        let legacy =
            Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
                .unwrap();
        let direct = Encryption::from_master_key(
            Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="),
            false,
        )
        .unwrap();
        assert_eq!(legacy.decrypt("gAAAAABrFDXnUCCPTwvEAHSvFUTISFUoEyexAtLqD4TdxlFyg4m4iVEkLLhhl6MuZSge-rNAYPHs6Gcmdqm2BM0WE_H3hfoVubC4p3I2Eodr78Se-uNIviK_nsqzUjF4ALHVt1PZig2I").unwrap(), "synthetic-signing-key-for-interop-tests-01");
        assert_eq!(direct.decrypt("gAAAAABrFDXnt0CBoKmMAShUqv-aPCEe10PainOeFulsw1hrPK35UYgGoaMKjQnu8OntlAEds1Ro6K3Ws3uQ5BNmeAyEB55KH1WnQ1C8c5-8FYhKCpbkc8U=").unwrap(), "synthetic encrypted parameter");
    }

    #[test]
    fn decrypts_python_fernet_with_a_standard_base64_master_key() {
        // Synthetic key and token from Python cryptography.fernet.Fernet.
        let key = "+//7//v/+//7//v/+//7//v/+//7//v/+//7//v/+/8=";
        let encryption = Encryption::from_master_key(Some(key), false).unwrap();
        let token = "gAAAAABrGSJvqR9yITOD2eBNtxbIhPpZ-TAXGNkJkkpVZ4K0j7Mlt8JWWKdoNZIAY0Xquz9W4IoCCvTutzuAds9Jgu4_7oarBzkboRZTbOPRnOJnktOPmfj8e-cd0kBqavf-mNVPpI4x";
        assert_eq!(
            encryption.decrypt(token).unwrap(),
            "synthetic legacy alphabet parameter"
        );
        let normalized = key.replace('+', "-").replace('/', "_");
        let url_safe = Encryption::from_master_key(Some(&normalized), false).unwrap();
        assert_eq!(encryption.decrypt(token), url_safe.decrypt(token));
        assert_ne!(
            encryption.authenticate(b"domain", b"message"),
            url_safe.authenticate(b"domain", b"message")
        );
    }

    #[test]
    fn wrong_keys_and_invalid_values_never_return_plaintext() {
        let encryption =
            Encryption::from_master_key(Some("synthetic passphrase for legacy test"), false)
                .unwrap();
        let value = encryption.encrypt("Paramètre synthétique");
        assert_eq!(encryption.decrypt(&value).unwrap(), "Paramètre synthétique");
        let wrong =
            Encryption::from_master_key(Some("different synthetic passphrase for test"), false)
                .unwrap();
        assert!(wrong.decrypt(&value).is_err());
        assert!(encryption.decrypt("plaintext").is_err());
        assert!(Encryption::from_master_key(Some("short"), false).is_err());
    }

    #[test]
    fn action_authentication_preserves_the_configured_key_spelling() {
        let canonical = r#"["team_list",{"limit":50,"offset":0,"search":"Équipe"}]"#;
        for (key, fingerprint) in [
            (
                "synthetic legacy master passphrase 01",
                "341c06ef43c952921bdc49933803b29803196a61d740d3ab7de9a60838a6b3f6",
            ),
            (
                "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
                "2946e5a22593f249abc8f024aab9bb00e0d4260e6cc7901291ee0d06fed4b93c",
            ),
        ] {
            let encryption = Encryption::from_master_key(Some(key), false).unwrap();
            let tag = encryption.authenticate(b"galaris-action-v1:", canonical.as_bytes());
            assert_eq!(hex::encode(tag), fingerprint);
            assert_ne!(
                tag,
                encryption.authenticate(b"another-domain:", canonical.as_bytes())
            );
        }
    }
}
