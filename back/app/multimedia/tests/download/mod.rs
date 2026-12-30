use super::*;
use std::net::{IpAddr, Ipv4Addr};
#[test]
fn rejects_private_special_and_redirectable_destinations() {
    for ip in [
        "127.0.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "192.0.0.1",
        "::1",
        "::ffff:8.8.8.8",
        "2002:7f00:1::",
        "2001:db8::1",
    ] {
        assert!(!outbound_https::public_ip(ip.parse().unwrap()), "{ip}");
    }
    assert!(outbound_https::public_ip(IpAddr::V4(Ipv4Addr::new(
        8, 8, 8, 8
    ))));
    assert!(
        validate(&Url::parse("https://media.example.invalid/result?sig=example").unwrap())
            .is_ok()
    );
    assert!(validate(&Url::parse("https://media.example.invalid:444/x").unwrap()).is_ok());
    for url in [
        "http://media.example.invalid/x",
        "https://user@media.example.invalid/x",
        "https://media.example.invalid:0/x",
        "https://media.example.invalid/x#token",
    ] {
        assert!(validate(&Url::parse(url).unwrap()).is_err());
    }
}
