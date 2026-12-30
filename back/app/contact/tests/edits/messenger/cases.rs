#[test]
fn messenger_contacts_keep_transport_ids_and_match_historical_sources() {
    assert_eq!(canonical_contact_user_id("mail", "Alex <ALEx@Example.org>").as_deref(), Some("alex@example.org"));
    assert!(canonical_contact_user_id("mail", "not-mail").is_none());
    assert_eq!(canonical_contact_user_id("matrix", " @Case:Example.org ").as_deref(), Some(" @Case:Example.org "));
    assert_eq!(bounded("  Example\n  Sender  "), "Example Sender");
    assert_eq!(bounded(&"é".repeat(501)).chars().count(), 500);
    assert_eq!(projection_ref(7, "telegram", "Sender:42"),
        "d6a64c6b2ac74707fe0557520bb7190e3c72e55e6a3f2c55cff7f6299e8ea92f");
}
