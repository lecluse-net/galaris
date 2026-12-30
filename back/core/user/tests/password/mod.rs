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
