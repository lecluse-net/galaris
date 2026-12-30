#[test]
fn shared_index_matches_python_catalogue_for_public_unicode_metadata() {
    // Produced by app.services.catalog.catalog_entry_from_definition.
    let doc = Document::new(
        "internal",
        "mcp__galaris__find",
        " chercher   été 🎉 ",
        &json!({
            "properties":{"query":{"type":"string","default":"hidden","description":" Text "}},
            "required":["query"]
        }),
        None,
    );
    assert_eq!(
        doc.definition_fingerprint,
        "1abb5dd01955a67819414761d7b6e420e133791d8294c6c028c7d5d15e7b3bf0"
    );
    assert_eq!(
        doc.text(),
        "find\nchercher été 🎉\nInputs: query (string required): Text"
    );
    assert!(!doc.parameters_json_schema.to_string().contains("hidden"));
}
