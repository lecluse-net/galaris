#[test]
fn creation_inputs_keep_alternatives_and_reject_missing_destinations() {
    let schema = contact::schema(contact::Tool::Create);
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(!validator.is_valid(&json!({"display_name":"Example"})));
    assert!(!validator.is_valid(&json!({"display_name":"Example","coordinates":{"phone_numbers":[]}})));
    assert!(validator.is_valid(&json!({"display_name":"Example","email":"a@example.org"})));
    assert!(validator.is_valid(&json!({"display_name":"Example","coordinates":{"phone_numbers":[{"number":"12345"}]}})));
    assert!(validator.is_valid(&json!({"display_name":"Example","coordinates":{"postal_addresses":[{"city":"Example"}]}})));
    assert!(validator.is_valid(&json!({"service_code":"synthetic","address_book_connection_id":1,
        "contact_id":"provider-locator","vcard":"BEGIN:VCARD\nEND:VCARD"})));
    let tool = caps::PROJECT.iter().find(|t| t.name == "project_create").unwrap();
    let schema = project::managed_definition(tool)["inputSchema"].take();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(!validator.is_valid(&json!({"title":"Example","project_id":null})));
    assert!(validator.is_valid(&json!({"title":"Example","project_id":1})));
    assert!(validator.is_valid(&json!({"title":"Example","parent_id":1})));
}
