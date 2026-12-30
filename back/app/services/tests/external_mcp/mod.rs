#[test]
fn static_mcp_secrets_must_authenticate_before_dispatch() {
    let current =
        super::Encryption::from_master_key(Some("synthetic service signing material 1"), false)
            .unwrap();
    let old =
        super::Encryption::from_master_key(Some("synthetic service signing material 2"), false)
            .unwrap();
    let saved = current.encrypt("synthetic static credential");
    assert_eq!(
        super::runtime_secret(&saved, &current).as_deref(),
        Some("synthetic static credential")
    );
    assert!(super::runtime_secret(&saved, &old).is_none());
    assert_eq!(
        super::runtime_secret("legacy plaintext", &current).as_deref(),
        Some("legacy plaintext")
    );
}

#[test]
fn credentials_never_follow_an_account_to_another_origin() {
    let value = |_: &str| Some("another.invalid".to_owned());
    assert!(super::endpoint("https://${connection:server}/rpc", value).is_none());
    assert!(
        super::endpoint("https://mcp.invalid/path/${connection:missing}", |_| None).is_none()
    );
    let target =
        super::endpoint("https://mcp.invalid/path/${connection:server}", value).unwrap();
    assert_eq!(target.as_str(), "https://mcp.invalid/path/another.invalid");
}
