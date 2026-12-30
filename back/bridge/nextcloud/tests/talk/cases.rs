#[test]
fn talk_keeps_the_authorized_audience_and_encodes_the_whole_token() {
    let members = json!([{"actorId":"local"},{"actorId":"peer"},{"actorId":"other"}]);
    assert!(joined(&members, "local", false).is_none());
    assert!(joined(&members, "local", true).unwrap().contains("other"));
    assert!(joined(&members, "absent", true).is_none());
    assert!(valid_token(&"é".repeat(512)));
    assert_eq!(segment("a:b #x"), "a%3Ab%20%23x");
    assert!(!valid_token("../other"));
}
