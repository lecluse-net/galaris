//! Shared token encryption and keyed authentication.

use base64::{Engine, engine::general_purpose::URL_SAFE};
use fernet::Fernet;
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha256;

// Fernet binary tokens contain a version byte, timestamp, IV, at least one
// ciphertext block and an HMAC. Check the encoding for legacy plaintext;
// this function does not authenticate the token.
pub fn looks_encrypted(value: &str) -> bool {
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
    pub fn authenticate(&self, domain: &[u8], canonical: &[u8]) -> [u8; 32] {
        let mut authentication = self.authentication.clone();
        authentication.update(domain);
        authentication.update(canonical);
        authentication.finalize().into_bytes().into()
    }
}

#[cfg(test)]
mod tests;
