#[test]
fn registered_tool_definitions_are_unique_and_have_usable_input_schemas() {
    use std::collections::BTreeSet;
    let file_read = Tool::Documentation(Operation::ReadSource);
    let mut scoped = file_read.definition();
    scoped["description"] = json!("Synthetic private scope");
    scoped["inputSchema"]["properties"] = json!({});
    let other = describe(file_read.name()).unwrap();
    assert_ne!(other["description"], scoped["description"]);
    assert_ne!(other["inputSchema"], scoped["inputSchema"]);
    let mut public = BTreeSet::new();
    let definitions = Tool::registered().map(Tool::definition)
        .chain([delegation::definition(), inventory::definition()])
        .chain([console_definition(), search_definition()])
        .chain(PROJECT.iter().map(project::definition));
    #[cfg(target_os = "linux")]
    let definitions = definitions.chain(
        crate::app::multimedia::analysis::Read::ALL.into_iter().map(|op| op.definition())
    );
    for definition in definitions {
        let name=definition["name"].as_str().expect("MCP name");
        assert!(public.insert(name.to_owned()),"Duplicate MCP definition for {name}");
        assert!(reserved(name), "External discovery must not shadow {name}");
        let schema=&definition["inputSchema"];
        assert_eq!(schema["type"],"object","Invalid schema for {name}");
        super::arguments::assert_contract(name, schema);
        jsonschema::validator_for(schema).unwrap_or_else(|e|panic!("Invalid {name} schema: {e}"));
    }
    let native=super::native::registered_names();
    // Only catalogue names, never a user's tool set, arguments or receipts.
    println!("MCP public registrations {}",json!(public));
    println!("MCP native registrations {}",json!(native));
}
