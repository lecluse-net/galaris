#[test]
fn card_size_is_negotiated_by_the_server_and_boundaries_are_logical_lines() {
    let payload = "x".repeat(1_048_577);
    let card = format!("begin:vcard\r\nFN:Test\r\nNOTE:BEGIN:VCARD\r\n {payload}\r\nend:vcard\r\n");
    assert!(validate(&card).is_ok());
    assert!(validate(&format!("{card}{card}")).is_err());
    assert!(validate("BEGIN:VCARD\nBEGIN:VC\n ARD\nEND:VCARD").is_err());
    assert!(validate("BEGIN:VCARD\nFN:Name").is_err());
}
