#[test]
fn memory_contact_hash_matches_python_directory_rendering() {
    let card = directory::Card {
        memory_item_id: Uuid::from_u128(1),
        owner_agent_id: 3,
        display_name: "Étoile".into(),
        memory_title: "Contact — Étoile".into(),
        identities: vec![directory::Identity {
            id: Uuid::from_u128(2),
            kind: "messenger".into(),
            namespace: "mail".into(),
            external_id: "fixture@example.invalid".into(),
            display_name: "Étoile".into(),
            galaris_user_id: None,
        }],
        created_at: "2024-01-01T00:00:00Z".parse().unwrap(),
        updated_at: Some("2024-01-02T00:00:00.120000Z".parse().unwrap()),
        coordinates: serde_json::from_value(serde_json::json!({"phone_numbers":[{"number":"+12025550123"}]}))
            .unwrap(),
    };
    let contact = directory::Contact { card, linked_memory_count: 4 };
    // Produced with MessengerContactRecord and read_contact_json's encoder.
    assert_eq!(
        checksum(contact).unwrap(),
        "d0c645e6224af9b653419336bac2251024c563cc95bfe8ffb5fcc860b9923367"
    );
}
