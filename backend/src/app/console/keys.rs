use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use sha2::{Digest, Sha256};
use ssh_key::{LineEnding, PrivateKey, private::Ed25519Keypair};

pub(super) fn generate() -> Option<(String, String)> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).ok()?;
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    Some((
        key.to_openssh(LineEnding::LF).ok()?.to_string(),
        key.public_key().to_openssh().ok()?,
    ))
}

pub(super) fn public_from_private(private: &str, passphrase: Option<&str>) -> Option<String> {
    let key = PrivateKey::from_openssh(private).ok()?;
    let key = if key.is_encrypted() {
        key.decrypt(passphrase?).ok()?
    } else {
        key
    };
    key.public_key().to_openssh().ok()
}

/// Display untrusted SSH public material for a human to confirm. Scanning
/// never changes a connection or implicitly trusts the observed key.
pub(super) fn describe_host_key(key: &[u8]) -> Option<(String, String)> {
    let length = usize::try_from(u32::from_be_bytes(key.get(..4)?.try_into().ok()?)).ok()?;
    let algorithm = std::str::from_utf8(key.get(4..4_usize.checked_add(length)?)?).ok()?;
    if !super::sftp::is_key_algorithm(algorithm) {
        return None;
    }
    Some((
        format!("{algorithm} {}", STANDARD.encode(key)),
        format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(key))),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_key_matches_the_generated_private_key_and_openssh_pin() {
        let (secret, public) = generate().unwrap();
        let parsed = PrivateKey::from_openssh(secret).unwrap();
        assert_eq!(parsed.public_key().to_openssh().unwrap(), public);
        let (canonical, fingerprint) =
            describe_host_key(&parsed.public_key().to_bytes().unwrap()).unwrap();
        assert_eq!(canonical, public);
        assert_eq!(
            fingerprint,
            parsed
                .public_key()
                .fingerprint(ssh_key::HashAlg::Sha256)
                .to_string()
        );
        assert!(describe_host_key(&[255, 255, 255, 255]).is_none());
    }
}
