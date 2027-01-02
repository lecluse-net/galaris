use super::*;

#[test]
fn literal_and_mapped_addresses_obey_the_same_network_rules() {
    for address in [
        "127.0.0.1",
        "::1",
        "169.254.169.254",
        "::ffff:169.254.169.254",
        "100.100.100.200",
        "fe80::1",
        "224.0.0.1",
        "2001:db8::1",
    ] {
        assert!(!is_allowed(address.parse().unwrap()), "{address}");
    }
    for address in [
        "8.8.8.8",
        "10.20.30.40",
        "192.168.3.2",
        "::ffff:192.168.3.2",
        "fd00::1",
        "2606:4700:4700::1111",
    ] {
        assert!(is_allowed(address.parse().unwrap()), "{address}");
    }
}

#[test]
fn only_approved_icloud_shards_share_credentials_and_writes_never_redirect() {
    let first = parse_https("https://caldav.icloud.com/").unwrap();
    let second = parse_https("https://p123-caldav.icloud.com/").unwrap();
    let fake = parse_https("https://p123-caldav.icloud.com.example.invalid/").unwrap();
    assert!(same_origin(&first, &second, true));
    assert!(!same_origin(&first, &second, false));
    assert!(!same_origin(&first, &fake, true));
    assert_eq!(
        parse_https("https://account:secret@example.invalid/").unwrap_err(),
        Error::InvalidUrl
    );

    let mut outgoing = Request {
        method: Method::PUT,
        url: &first,
        auth: Authorization::None,
        headers: HeaderMap::new(),
        body: None,
        accept_status: &[],
        allow_redirects: true,
        icloud: true,
    };
    assert_eq!(
        next_redirect(&outgoing, &first, "/other").unwrap_err(),
        Error::Redirect
    );
    outgoing.method = Method::from_bytes(b"REPORT").unwrap();
    assert_eq!(
        next_redirect(&outgoing, &first, fake.as_str()).unwrap_err(),
        Error::Redirect
    );
    assert_eq!(
        next_redirect(&outgoing, &first, second.as_str()).unwrap(),
        second
    );
}
