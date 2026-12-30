use super::*;

#[test]
fn every_address_must_pass_even_when_another_one_matches() {
    let destination = Destination::parse(
        "wss://A.Example.com./room",
        &["93.184.215.14".into(), "::ffff:192.168.1.2".into()],
    )
    .unwrap();
    assert_eq!(destination.origin, "https://a.example.com:443");
    assert!(destination.local);
    assert_eq!(destination.accepts("93.184.215.0/24", true), Some(false));
    assert_eq!(
        destination.accepts("93.184.215.0/24,192.168.0.0/16", true),
        Some(true)
    );
    assert_eq!(destination.accepts("192.168.0.0/16", false), Some(false));
    assert_eq!(destination.accepts("*.example.com:443", true), Some(true));
    assert_eq!(destination.accepts("*.example.com:80", true), Some(false));
    assert_eq!(destination.accepts("*.example.com, bad:port", true), None);
    assert!(Destination::parse("https://user@a.example.com", &[]).is_none());
    let mut policy = "irrelevant.example.test,".repeat(1_000);
    policy.push_str("192.168.0.0/16");
    assert_eq!(destination.accepts(&policy, false), Some(false));
    assert_eq!(destination.accepts(&policy, true), Some(false));
    policy.push_str(",93.184.215.0/24");
    assert_eq!(destination.accepts(&policy, true), Some(true));
    policy.push_str(",invalid:port");
    assert_eq!(destination.accepts(&policy, true), None);
}
