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
