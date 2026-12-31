use super::*;

#[test]
fn model_key_matches_python_index_with_unicode_and_ignores_credentials() {
    let mut model = ConfiguredEmbedding {
        provider_id: 7,
        provider_type: "ollama".into(),
        catalog_code: Some("ollama".into()),
        base_url: "http://localhost:11434/".into(),
        api_key: Some("first-synthetic-key".into()),
        model_code: "fixture-vector".into(),
        model_name: "Étoile 🪐".into(),
    };
    let expected = "639c8fc4916a9b11842c1b7d9360a6ebe4beeeb8301f49399865542d5e7d4541";
    assert_eq!(model.key(), expected);
    model.api_key = Some("rotated-synthetic-key".into());
    assert_eq!(model.key(), expected);
    model.model_name.push('!');
    assert_ne!(model.key(), expected);
}
